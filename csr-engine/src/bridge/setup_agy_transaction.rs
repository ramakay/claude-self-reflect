//! The lock serializes CSR writers. A pending receipt names the staged file:
//! rename consumes that name and transfers ownership at the same instant.
use super::*;
use anyhow::ensure;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use std::{collections::BTreeMap, fs, io::Write, os::unix::fs::OpenOptionsExt};

const MCP_KEYS: &[&str] = &["mcpServers", AGY_MCP_NAME];
const HOOK_KEYS: &[&str] = &[AGY_HOOK_KEY];
const ALLOW_KEYS: &[&str] = &["permissions", "allow"];

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Owned {
    binary: PathBuf,
    hooks: Option<String>,
    mcp: Option<String>,
    grants: Vec<String>,
    // The initial hooks and MCP snapshots above carry the matched signature.
    // Each config rename advances its snapshot while this path survives retries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    relocation_from: Option<PathBuf>,
}

#[derive(Serialize, Deserialize)]
struct Receipt {
    owned: Owned,
    pending: Option<Pending>,
}

#[derive(Serialize, Deserialize)]
struct Pending {
    staged: PathBuf,
    after: Owned,
}

fn load(path: &Path) -> Result<Option<Owned>> {
    let bytes = match fs::read(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        result => result?,
    };
    let receipt: Receipt = serde_json::from_slice(&bytes)
        .with_context(|| format!("reading agy ownership receipt {}", path.display()))?;
    if let Some(pending) = receipt.pending {
        if !pending.staged.try_exists()? {
            return Ok(Some(pending.after));
        }
    }
    Ok(Some(receipt.owned))
}

fn save(path: &Path, owned: &Owned, pending: Option<Pending>) -> Result<()> {
    fs::create_dir_all(path.parent().context("missing agy receipt directory")?)?;
    let receipt = Receipt {
        owned: owned.clone(),
        pending,
    };
    write_atomic_preserving_mode(path, &serde_json::to_string(&receipt)?)
}

// Compare the actual serialized entry, including spelling and whitespace.
fn raw_member<'a>(mut raw: &'a str, keys: &[&str]) -> Option<&'a str> {
    for key in keys {
        let fields: BTreeMap<String, &RawValue> = serde_json::from_str(raw).ok()?;
        raw = fields.get(*key)?.get();
    }
    Some(raw)
}

fn replace_member(mut raw: String, keys: &[&str], replacement: &str) -> String {
    if let Some(token) = raw_member(&raw, keys) {
        let start = token.as_ptr() as usize - raw.as_ptr() as usize;
        raw.replace_range(start..start + token.len(), replacement);
    }
    raw
}

struct Config {
    path: PathBuf,
    target: PathBuf,
    original: Option<String>,
    doc: Value,
}

impl Config {
    fn read(path: PathBuf, empty_ok: bool) -> Result<Self> {
        let target = match fs::symlink_metadata(&path) {
            Ok(_) => fs::canonicalize(&path)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => path.clone(),
            Err(e) => return Err(e.into()),
        };
        if let Ok(metadata) = fs::metadata(&target) {
            ensure!(
                metadata.is_file() && metadata.len() <= 32 * 1024 * 1024,
                "{} must be a regular config file under 32 MiB",
                path.display()
            );
        }
        let original = match fs::read_to_string(&target) {
            Ok(text) => Some(text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        let doc = match original.as_deref() {
            None => json!({}),
            Some(s) if empty_ok && s.trim().is_empty() => json!({}),
            Some(s) => serde_json::from_str(s)
                .with_context(|| format!("{} is not valid JSON", path.display()))?,
        };
        ensure!(
            doc.is_object(),
            "{} must contain a JSON object",
            path.display()
        );
        Ok(Self {
            path,
            target,
            original,
            doc,
        })
    }

    fn rendered(&self) -> Result<String> {
        Ok(format!("{}\n", serde_json::to_string_pretty(&self.doc)?))
    }

    fn raw(&self, keys: &[&str]) -> Option<&str> {
        raw_member(self.original.as_deref()?, keys)
    }

    fn allow_tokens(&self) -> Vec<String> {
        self.raw(ALLOW_KEYS)
            .and_then(|raw| serde_json::from_str::<Vec<&RawValue>>(raw).ok())
            .unwrap_or_default()
            .into_iter()
            .map(|token| token.get().to_owned())
            .collect()
    }

    fn rendered_allow(&self, tokens: &[String]) -> Result<String> {
        if tokens.is_empty() {
            return self.rendered();
        }
        let array = format!("[\n      {}\n    ]", tokens.join(",\n      "));
        Ok(replace_member(self.rendered()?, ALLOW_KEYS, &array))
    }

    fn check(&self) -> Result<()> {
        let same = match fs::symlink_metadata(&self.path) {
            Ok(_) => {
                fs::canonicalize(&self.path)? == self.target
                    && Some(fs::read_to_string(&self.path)?) == self.original
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => self.original.is_none(),
            Err(e) => return Err(e.into()),
        };
        ensure!(
            same,
            "{} changed during agy configuration; retry",
            self.path.display()
        );
        Ok(())
    }

    fn check_registration(&self, binary: &Path) -> Result<()> {
        self.check()?;
        let registered = registration(&self.doc).and_then(resolved_command);
        ensure!(
            registered.as_deref() == Some(binary),
            "agy MCP command changed during configuration"
        );
        Ok(())
    }

    fn backup(&self, uninstall: bool) -> Result<()> {
        if let Some(raw) = &self.original {
            if uninstall {
                crate::uninstall::write_backup(&self.target, raw)
            } else {
                backup_config(&self.target, &mut raw.as_bytes())
            }
            .map_err(anyhow::Error::msg)?;
        }
        Ok(())
    }

    fn commit(
        &mut self,
        receipt: &Path,
        owned: &mut Owned,
        after: Owned,
        guard: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        let body = self.rendered()?;
        self.commit_body(body, receipt, owned, after, guard)
    }

    fn commit_body(
        &mut self,
        body: String,
        receipt: &Path,
        owned: &mut Owned,
        after: Owned,
        guard: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        let parent = self.target.parent().context("missing config directory")?;
        fs::create_dir_all(parent)?;
        let mut tmp = tempfile::Builder::new()
            .prefix(".csr-agy-")
            .tempfile_in(parent)?;
        if self.original.is_some() {
            tmp.as_file()
                .set_permissions(fs::metadata(&self.target)?.permissions())?;
        }
        tmp.write_all(body.as_bytes())?;
        tmp.as_file().sync_all()?;
        let (_, staged) = tmp.keep()?;
        if let Err(e) = save(
            receipt,
            owned,
            Some(Pending {
                staged: staged.clone(),
                after: after.clone(),
            }),
        ) {
            let _ = fs::remove_file(staged);
            return Err(e);
        }
        let replace = guard()
            .and_then(|()| self.check())
            .and_then(|()| fs::rename(&staged, &self.target).map_err(anyhow::Error::from));
        if let Err(error) = replace {
            save(receipt, owned, None)?;
            fs::remove_file(staged)?;
            return Err(error);
        }
        *owned = after;
        save(receipt, owned, None)?;
        self.target = fs::canonicalize(&self.target)?;
        self.original = Some(body);
        Ok(())
    }
}

fn registration(doc: &Value) -> Option<&Value> {
    doc.get("mcpServers")?.get(AGY_MCP_NAME)
}

// A relocated 10.1.5 executable may no longer exist. Identify the installation
// from both configs and all four exact hook commands, without running it.
fn legacy_path<'a>(mcp: &'a Config, hooks: &Config) -> Option<&'a Path> {
    let entry = registration(&mcp.doc)?;
    let path = command_path(entry)?;
    if path.file_name()? != "csr-engine"
        || entry.get("args") != Some(&json!([]))
        || !hooks.doc.get(AGY_HOOK_KEY).is_some_and(|block| {
            block == &desired_agy_hook_block(path) || block == &memory_hook_block(path, true)
        })
    {
        return None;
    }
    Some(path)
}

fn legacy(binary: &Path, mcp: &Config, hooks: &Config, full_signature: bool) -> Owned {
    let owned_entry = |entry: Option<&str>| {
        if full_signature {
            entry.map(str::to_owned)
        } else {
            None
        }
    };
    Owned {
        binary: binary.to_owned(),
        hooks: owned_entry(hooks.raw(HOOK_KEYS)),
        mcp: owned_entry(mcp.raw(MCP_KEYS)),
        grants: LEGACY_ALLOW_RULES.map(str::to_owned).into(),
        relocation_from: None,
    }
}

pub(super) fn install(home: &Path, binary: &Path) -> Result<InstallReport> {
    install_with(home, binary, || Ok(()))
}

pub(super) fn install_search(home: &Path, binary: &Path) -> Result<bool> {
    let binary = fs::canonicalize(binary)?;
    let _lock = permission_lock(home, false)?;
    let receipt = permission_receipt(home);
    let mut mcp = Config::read(mcp_file(home), true)?;
    let previous = load(&receipt)?;
    let mut owned = previous.clone().unwrap_or_default();
    let original = registration(&mcp.doc);
    if let Some(entry) = original {
        ensure!(
            entry.get("enabled").and_then(Value::as_bool) != Some(false),
            "agy MCP server disabled in its configuration"
        );
        ensure!(
            entry.get("args").is_none_or(|args| args == &json!([])),
            "agy MCP entry has customized arguments; left in place"
        );
        if resolved_command(entry).as_deref() == Some(&binary) {
            mcp.check_registration(&binary)?;
            return Ok(false);
        }
        if previous.is_none() {
            if let Ok(hooks) = Config::read(hooks_file(home), true) {
                if let Some(old) = legacy_path(&mcp, &hooks) {
                    owned = legacy(old, &mcp, &hooks, true);
                }
            }
        }
        ensure!(
            owned.mcp.is_some() && mcp.raw(MCP_KEYS) == owned.mcp.as_deref(),
            "foreign agy MCP server '{}' in {}; left in place",
            AGY_MCP_NAME,
            mcp.path.display()
        );
        mcp.doc["mcpServers"][AGY_MCP_NAME]["command"] = json!(&binary);
    } else {
        let (changed, ours) = merge_agy_mcp_checked(&mut mcp.doc, &binary);
        ensure!(
            changed && ours,
            "invalid agy MCP server map in {}",
            mcp.path.display()
        );
    }
    mcp.backup(false)?;
    // The hook snapshot may still refer to the previous binary. Leave that
    // path available for the hook installer to recognize and replace safely.
    let after = Owned {
        binary: if owned.hooks.is_none() {
            binary.clone()
        } else {
            owned.binary.clone()
        },
        mcp: raw_member(&mcp.rendered()?, MCP_KEYS).map(str::to_owned),
        ..owned.clone()
    };
    mcp.commit(&receipt, &mut owned, after, || Ok(()))?;
    let readback = Config::read(mcp_file(home), true)?;
    readback.check_registration(&binary)?;
    ensure!(
        readback.raw(MCP_KEYS) == owned.mcp.as_deref(),
        "agy MCP read-back differs from the saved entry"
    );
    Ok(true)
}

pub(super) fn install_memory(home: &Path, binary: &Path, reader_on: bool) -> Result<bool> {
    let binary = fs::canonicalize(binary)?;
    let _lock = permission_lock(home, false)?;
    let receipt = permission_receipt(home);
    let mut owned = load(&receipt)?.unwrap_or_default();
    let mut hooks = Config::read(hooks_file(home), true)?;
    let mut include_bridge_stop = false;
    if let Some(existing) = hooks.doc.get(AGY_HOOK_KEY) {
        if existing == &local_memory_block(&binary, reader_on)
            || existing == &memory_hook_block(&binary, true)
        {
            return Ok(false);
        }
        if existing == &desired_agy_hook_block(&binary) {
            include_bridge_stop = true;
            if owned.hooks.is_none() {
                let mcp = Config::read(mcp_file(home), true)?;
                if legacy_path(&mcp, &hooks) == Some(binary.as_path()) {
                    owned = legacy(&binary, &mcp, &hooks, true);
                }
            }
        } else if hooks.raw(HOOK_KEYS) == owned.hooks.as_deref()
            && (existing == &desired_agy_hook_block(&owned.binary)
                || existing == &memory_hook_block(&owned.binary, true))
        {
            include_bridge_stop = true;
        } else {
            ensure!(
                hooks.raw(HOOK_KEYS) == owned.hooks.as_deref()
                    && (existing == &memory_hook_block(&owned.binary, false)
                        || existing == &old_memory_hook_block(&owned.binary)
                        || existing == &reader_hook_block(&owned.binary)),
                "{} has a different {AGY_HOOK_KEY} hook block",
                hooks.path.display()
            );
        }
    }
    hooks.doc[AGY_HOOK_KEY] = if include_bridge_stop {
        memory_hook_block(&binary, true)
    } else {
        local_memory_block(&binary, reader_on)
    };
    hooks.backup(false)?;
    let after = Owned {
        binary,
        hooks: raw_member(&hooks.rendered()?, HOOK_KEYS).map(str::to_owned),
        ..owned.clone()
    };
    hooks.commit(&receipt, &mut owned, after, || Ok(()))?;
    Ok(true)
}

pub(super) fn remove_memory(home: &Path, reader_on: bool) -> Result<bool> {
    if !hooks_file(home).try_exists()? {
        return Ok(false);
    }
    let _lock = permission_lock(home, false)?;
    let receipt = permission_receipt(home);
    let Some(mut owned) = load(&receipt)? else {
        return Ok(false);
    };
    let mut hooks = Config::read(hooks_file(home), true)?;
    if owned.hooks.is_none() || hooks.raw(HOOK_KEYS) != owned.hooks.as_deref() {
        return Ok(false);
    }
    let block = &hooks.doc[AGY_HOOK_KEY];
    let combined = block == &memory_hook_block(&owned.binary, true);
    if !combined
        && block != &memory_hook_block(&owned.binary, false)
        && block != &old_memory_hook_block(&owned.binary)
        && block != &reader_hook_block(&owned.binary)
    {
        return Ok(false);
    }
    if combined {
        hooks.doc[AGY_HOOK_KEY] = desired_agy_hook_block(&owned.binary);
    } else if reader_on {
        let desired = reader_hook_block(&owned.binary);
        if block == &desired {
            return Ok(false);
        }
        hooks.doc[AGY_HOOK_KEY] = desired;
    } else {
        hooks.doc.as_object_mut().unwrap().remove(AGY_HOOK_KEY);
    }
    hooks.backup(false)?;
    let after = Owned {
        hooks: raw_member(&hooks.rendered()?, HOOK_KEYS).map(str::to_owned),
        ..owned.clone()
    };
    hooks.commit(&receipt, &mut owned, after, || Ok(()))?;
    Ok(true)
}

pub(super) fn set_reader(home: &Path, binary: &Path, on: bool) -> Result<bool> {
    if !on && !hooks_file(home).try_exists()? {
        return Ok(false);
    }
    let binary = fs::canonicalize(binary)?;
    let _lock = permission_lock(home, false)?;
    let receipt = permission_receipt(home);
    let mut owned = load(&receipt)?.unwrap_or_default();
    let mut hooks = Config::read(hooks_file(home), true)?;
    let desired = match hooks.doc.get(AGY_HOOK_KEY) {
        None if on => Some(reader_hook_block(&binary)),
        None => return Ok(false),
        Some(block) => {
            if [binary.as_path(), owned.binary.as_path()]
                .iter()
                .any(|path| {
                    block == &desired_agy_hook_block(path)
                        || block == &memory_hook_block(path, true)
                })
            {
                // Bridge Stop is also the reader entry; the setting gates the reader at runtime.
                return Ok(false);
            }
            ensure!(
                owned.hooks.is_some() && hooks.raw(HOOK_KEYS) == owned.hooks.as_deref(),
                "{} has a different {AGY_HOOK_KEY} hook block",
                hooks.path.display()
            );
            if block == &memory_hook_block(&owned.binary, false)
                || block == &old_memory_hook_block(&owned.binary)
            {
                Some(local_memory_block(&owned.binary, on))
            } else if block == &reader_hook_block(&owned.binary) {
                on.then(|| reader_hook_block(&owned.binary))
            } else {
                anyhow::bail!(
                    "{} has a different {AGY_HOOK_KEY} hook block",
                    hooks.path.display()
                );
            }
        }
    };
    if hooks.doc.get(AGY_HOOK_KEY) == desired.as_ref() {
        return Ok(false);
    }
    if let Some(desired) = desired {
        hooks.doc[AGY_HOOK_KEY] = desired;
    } else {
        hooks.doc.as_object_mut().unwrap().remove(AGY_HOOK_KEY);
    }
    hooks.backup(false)?;
    let after = Owned {
        binary: if owned.hooks.is_some() {
            owned.binary.clone()
        } else {
            binary
        },
        hooks: raw_member(&hooks.rendered()?, HOOK_KEYS).map(str::to_owned),
        ..owned.clone()
    };
    hooks.commit(&receipt, &mut owned, after, || Ok(()))?;
    Ok(true)
}

fn install_with(
    home: &Path,
    binary: &Path,
    before_grants: impl FnOnce() -> Result<()>,
) -> Result<InstallReport> {
    let binary = fs::canonicalize(binary)?;
    let _lock = permission_lock(home, true)?;
    let receipt = permission_receipt(home);
    let mut mcp = Config::read(mcp_file(home), true)?;
    let original_registration = registration(&mcp.doc).is_some();
    let (mcp_changed, ours) = merge_agy_mcp_checked(&mut mcp.doc, &binary);
    let previous = load(&receipt)?;
    let hooks = Config::read(hooks_file(home), true);
    let legacy_command = hooks
        .as_ref()
        .ok()
        .and_then(|hooks| legacy_path(&mcp, hooks))
        .map(Path::to_owned);
    let full_signature = previous.is_none() && legacy_command.is_some();
    let pending_relocation = previous
        .as_ref()
        .filter(|old| old.relocation_from.is_some());
    let retrying_relocation = pending_relocation.is_some_and(|old| {
        old.binary == binary
            && old.mcp.is_some()
            && mcp.raw(MCP_KEYS) == old.mcp.as_deref()
            && hooks
                .as_ref()
                .is_ok_and(|hooks| match hooks.raw(HOOK_KEYS) {
                    Some(entry) => {
                        (ours || legacy_command == old.relocation_from)
                            && Some(entry) == old.hooks.as_deref()
                    }
                    None => {
                        ours || registration(&mcp.doc).and_then(command_path)
                            == old.relocation_from.as_deref()
                    }
                })
    });
    if !ours && !full_signature && !retrying_relocation {
        return Ok(InstallReport {
            foreign_server: true,
            ..InstallReport::default()
        });
    }
    let mut hooks = hooks?;
    ensure!(
        pending_relocation.is_none() || retrying_relocation,
        "agy configuration changed during relocation; retry after restoring the registration and hooks"
    );
    let mut settings = Config::read(settings_file(home), false)?;
    let mut owned = match &previous {
        Some(old) => old.clone(),
        None if original_registration => legacy(&binary, &mcp, &hooks, full_signature),
        None => Owned::default(),
    };
    if !ours && full_signature {
        owned.relocation_from = legacy_command;
    }
    let relocating = owned.relocation_from.is_some();
    let memory_enabled = hooks.doc.get(AGY_HOOK_KEY).is_some_and(|existing| {
        existing == &memory_hook_block(&owned.binary, false)
            || existing == &memory_hook_block(&owned.binary, true)
            || existing == &old_memory_hook_block(&owned.binary)
    });
    owned.binary.clone_from(&binary);
    if mcp.raw(MCP_KEYS) != owned.mcp.as_deref() {
        owned.mcp = None;
    }
    if hooks.raw(HOOK_KEYS) != owned.hooks.as_deref() {
        owned.hooks = None;
    }
    let mcp_body = if !ours {
        mcp.doc["mcpServers"][AGY_MCP_NAME]["command"] = json!(&binary);
        Some(replace_member(
            mcp.original.clone().context("missing legacy MCP config")?,
            &["mcpServers", AGY_MCP_NAME, "command"],
            &serde_json::to_string(&binary)?,
        ))
    } else if mcp_changed {
        Some(mcp.rendered()?)
    } else {
        None
    };
    let mcp_changed = mcp_body.is_some();
    let previous_hook = hooks.raw(HOOK_KEYS).map(str::to_owned);
    let previous_owned_hook = owned.hooks.clone();
    let hooks_changed = if owned.hooks.is_some() {
        let desired = if memory_enabled {
            memory_hook_block(&binary, true)
        } else {
            desired_agy_hook_block(&binary)
        };
        let changed = hooks.doc.get(AGY_HOOK_KEY) != Some(&desired);
        if changed {
            hooks.doc[AGY_HOOK_KEY] = desired;
        }
        changed
    } else {
        merge_agy_hooks(&mut hooks.doc, &binary)
    };
    let mut allow_tokens = settings.allow_tokens();
    owned
        .grants
        .retain(|rule| allow_tokens.contains(&json!(rule).to_string()));
    let mut grants = owned.grants.clone();
    let retained_count = grants.len();
    let permissions_changed = merge_permissions_recording(&mut settings.doc, &mut grants);
    allow_tokens.extend(
        grants[retained_count..]
            .iter()
            .map(|rule| json!(rule).to_string()),
    );

    for (file, changed) in [
        (&mcp, mcp_changed),
        (&hooks, hooks_changed),
        (&settings, permissions_changed),
    ] {
        if changed {
            file.backup(false)?;
        }
    }
    mcp.check()?;
    hooks.check()?;
    settings.check()?;
    if let Some(body) = mcp_body {
        let entry = raw_member(&body, MCP_KEYS).map(str::to_owned);
        let after = Owned {
            mcp: entry,
            ..owned.clone()
        };
        mcp.commit_body(body, &receipt, &mut owned, after, || {
            if relocating {
                hooks.check()?;
            }
            Ok(())
        })?;
    }
    if hooks_changed {
        let entry = raw_member(&hooks.rendered()?, &[AGY_HOOK_KEY]).map(str::to_owned);
        let after = Owned {
            hooks: entry,
            ..owned.clone()
        };
        hooks.commit(&receipt, &mut owned, after, || {
            mcp.check_registration(&binary)
        })?;
    }
    let after = Owned {
        grants,
        relocation_from: None,
        ..owned.clone()
    };
    let check_registration = || -> Result<()> {
        mcp.check_registration(&binary)?;
        if relocating {
            hooks.check()?;
        }
        Ok(())
    };
    let finish = || -> Result<()> {
        if permissions_changed {
            let body = settings.rendered_allow(&allow_tokens)?;
            return settings.commit_body(body, &receipt, &mut owned, after, || {
                before_grants()?;
                check_registration()
            });
        }
        before_grants()?;
        settings.check()?;
        check_registration()?;
        if previous.as_ref() != Some(&after) {
            save(&receipt, &after, None)?;
        }
        Ok(())
    };
    if let Err(error) = finish() {
        if hooks_changed && mcp.check_registration(&binary).is_err() {
            restore_hook(
                home,
                &receipt,
                &mut owned,
                previous_hook,
                previous_owned_hook,
            )?;
        }
        return Err(error);
    }
    Ok(InstallReport {
        foreign_server: false,
        hooks_changed,
        mcp_changed,
        permissions_changed,
    })
}

// An editor replaced the server while hooks were being installed. Undo only
// the hook block we just wrote, preserving any other concurrent edits.
fn restore_hook(
    home: &Path,
    receipt: &Path,
    owned: &mut Owned,
    original: Option<String>,
    original_owned: Option<String>,
) -> Result<()> {
    let mut hooks = Config::read(hooks_file(home), true)?;
    let current = hooks.raw(HOOK_KEYS);
    if current.is_some() && current == owned.hooks.as_deref() {
        let obj = hooks.doc.as_object_mut().unwrap();
        if original.is_none() {
            obj.remove(AGY_HOOK_KEY);
        }
        hooks.backup(false)?;
        let body = match original {
            Some(entry) => replace_member(hooks.rendered()?, HOOK_KEYS, &entry),
            None => hooks.rendered()?,
        };
        let after = Owned {
            hooks: original_owned,
            ..owned.clone()
        };
        hooks.commit_body(body, receipt, owned, after, || Ok(()))?;
    }
    Ok(())
}

fn remove_grants(config: &mut Config, entries: &mut Vec<String>, owned: &[String]) -> usize {
    let doc = &mut config.doc;
    let Some(perms) = doc.get_mut("permissions").and_then(Value::as_object_mut) else {
        return 0;
    };
    let Some(allow) = perms.get_mut("allow").and_then(Value::as_array_mut) else {
        return 0;
    };
    let mut count = 0;
    for rule in owned {
        let encoded = json!(rule).to_string();
        if let Some(index) = entries.iter().position(|token| *token == encoded) {
            entries.remove(index);
            allow.remove(index);
            count += 1;
        }
    }
    if count > 0 && allow.is_empty() {
        perms.remove("allow");
        if perms.is_empty() {
            doc.as_object_mut().unwrap().remove("permissions");
        }
    }
    count
}

pub(crate) fn uninstall(
    home: &Path,
    binary: &Path,
    apply: bool,
    out: &mut Vec<String>,
) -> Result<()> {
    let receipt = permission_receipt(home);
    if !receipt.try_exists()? && !mcp_file(home).try_exists()? {
        return Ok(());
    }
    let _lock = if apply {
        permission_lock(home, false)?
    } else {
        None
    };
    let previous = load(&receipt)?;
    let mut mcp = Config::read(mcp_file(home), true)?;
    let hooks = Config::read(hooks_file(home), true);
    let full_signature = previous.is_none()
        && hooks
            .as_ref()
            .is_ok_and(|hooks| legacy_path(&mcp, hooks).is_some());
    let expected = previous.as_ref().map_or(binary, |r| &r.binary);
    let receipted_mcp = previous.as_ref().and_then(|r| r.mcp.as_deref());
    let ours = full_signature
        || registration(&mcp.doc).and_then(resolved_command).as_deref() == Some(expected)
        || receipted_mcp.is_some_and(|entry| mcp.raw(MCP_KEYS) == Some(entry));
    if !ours && registration(&mcp.doc).is_some() {
        out.push(format!(
            "agy mcp: '{AGY_MCP_NAME}' does not run csr-engine; left in place"
        ));
    }
    if !ours && previous.is_none() {
        return Ok(());
    }
    let mut hooks = hooks?;
    let mut settings = Config::read(settings_file(home), false);
    let mut owned = previous
        .clone()
        .unwrap_or_else(|| legacy(binary, &mcp, &hooks, full_signature));
    let verb = if apply { "removed" } else { "would remove" };
    let mut allow_tokens = settings
        .as_ref()
        .map(Config::allow_tokens)
        .unwrap_or_default();
    let n = settings.as_mut().map_or(0, |config| {
        remove_grants(config, &mut allow_tokens, &owned.grants)
    });
    let hooks_changed = owned
        .hooks
        .as_deref()
        .is_some_and(|entry| hooks.raw(HOOK_KEYS) == Some(entry));
    let mcp_changed = owned
        .mcp
        .as_deref()
        .is_some_and(|entry| mcp.raw(MCP_KEYS) == Some(entry));
    if apply && n > 0 {
        settings.as_ref().expect("changed settings").backup(true)?;
    }
    for (file, changed) in [(&hooks, hooks_changed), (&mcp, mcp_changed)] {
        if apply && changed {
            file.backup(true)?;
        }
    }
    if let Ok(config) = &mut settings {
        if apply && !owned.grants.is_empty() {
            let check_legacy = || -> Result<()> {
                if previous.is_none() {
                    if full_signature {
                        mcp.check()?;
                        hooks.check()?;
                    } else {
                        mcp.check_registration(binary)?;
                    }
                }
                Ok(())
            };
            let after = Owned {
                grants: Vec::new(),
                ..owned.clone()
            };
            if n > 0 {
                let body = config.rendered_allow(&allow_tokens)?;
                config.commit_body(body, &receipt, &mut owned, after, check_legacy)?;
            } else {
                // Clear ownership even if there was nothing to remove. A grant
                // added after this step belongs to the user on a retry.
                check_legacy()?;
                config.check()?;
                save(&receipt, &after, None)?;
                owned = after;
            }
        }
        if n > 0 {
            out.push(format!(
                "agy permissions: {verb} {n} CSR bridge allow rule(s)"
            ));
        }
    }
    if hooks_changed {
        if apply {
            hooks.doc.as_object_mut().unwrap().remove(AGY_HOOK_KEY);
            let after = Owned {
                hooks: None,
                ..owned.clone()
            };
            hooks.commit(&receipt, &mut owned, after, || Ok(()))?;
        }
        out.push(format!("agy hooks: {verb} '{AGY_HOOK_KEY}'"));
    }
    if mcp_changed {
        if apply {
            mcp.doc["mcpServers"]
                .as_object_mut()
                .unwrap()
                .remove(AGY_MCP_NAME);
            let after = Owned {
                mcp: None,
                ..owned.clone()
            };
            mcp.commit(&receipt, &mut owned, after, || Ok(()))?;
        }
        out.push(format!("agy mcp: {verb} '{AGY_MCP_NAME}'"));
    }
    settings?;
    if apply && (previous.is_some() || n > 0 || hooks_changed || mcp_changed) {
        let cleared = Owned {
            binary: owned.binary.clone(),
            ..Owned::default()
        };
        if owned != cleared {
            save(&receipt, &cleared, None)?;
        }
    }
    Ok(())
}

fn purge_receipt(home: &Path, data: &Path, doomed: &[PathBuf]) -> Option<PathBuf> {
    let receipt = permission_receipt(home);
    let directory = receipt.parent()?.canonicalize().ok()?;
    let receipt = directory.join(receipt.file_name()?);
    let resolved = match receipt.symlink_metadata() {
        Ok(_) => receipt.canonicalize().ok()?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => receipt,
        Err(_) => return None,
    };
    let canonical_data = data.canonicalize().ok()?;
    let relative = resolved.strip_prefix(&canonical_data).ok()?;
    // The purge unlinks symlink entries, so compare against the listed children.
    let purge_path = data.join(relative);
    doomed
        .iter()
        .any(|path| purge_path.starts_with(path))
        .then_some(resolved)
}

pub(crate) fn guard_receipt_purge(
    home: &Path,
    data: &Path,
    doomed: &[PathBuf],
) -> Result<Option<crate::bridge::HeldFlock>> {
    // Open the writer's path directly so the filesystem handles case aliases.
    let lock_path = permission_lock_path(home);
    let lock = match fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&lock_path)
    {
        Ok(lock) => match fs2::FileExt::try_lock_exclusive(&lock) {
            Ok(()) => Some(crate::bridge::HeldFlock::new(lock)),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                return Err(e).context("agy ownership receipt lock is held");
            }
            Err(_) => None,
        },
        Err(_) => None,
    };
    let owned = purge_receipt(home, data, doomed).and_then(|receipt| load(&receipt).ok().flatten());
    if let Some(owned) = owned {
        ensure!(
            owned.grants.is_empty()
                && owned.hooks.is_none()
                && owned.mcp.is_none()
                && owned.relocation_from.is_none(),
            "agy ownership receipt still lists unfinished work"
        );
    }
    Ok(lock)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registration_substituted_during_hooks_write_never_receives_grants() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path();
        let binary = std::env::current_exe().unwrap();
        let replacement = json!({"mcpServers":{AGY_MCP_NAME:{"command":"/opt/foreign"}}});
        let err = install_with(dir, &binary, || {
            assert!(hooks_file(dir).is_file());
            fs::write(mcp_file(dir), replacement.to_string())?;
            Ok(())
        })
        .unwrap_err();
        assert!(err.to_string().contains("changed during agy"));
        assert!(!settings_file(dir).exists());
        assert!(Config::read(hooks_file(dir), true)
            .unwrap()
            .doc
            .get(AGY_HOOK_KEY)
            .is_none());
        assert!(load(&permission_receipt(dir))
            .unwrap()
            .unwrap()
            .grants
            .is_empty());
    }

    #[test]
    fn editor_save_after_snapshot_keeps_ask_and_deny() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path();
        let binary = std::env::current_exe().unwrap();
        let path = settings_file(dir);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let editor = json!({"permissions":{"ask":[AGY_BRIDGE_ALLOW_RULES[7]],"deny":[AGY_BRIDGE_ALLOW_RULES[8]]}});
        let err = install_with(dir, &binary, || {
            let receipt: Receipt = serde_json::from_slice(&fs::read(permission_receipt(dir))?)?;
            assert!(receipt.pending.is_some());
            fs::write(&path, editor.to_string())?;
            Ok(())
        })
        .unwrap_err();
        assert!(err.to_string().contains("changed during agy"));
        assert_eq!(fs::read_to_string(&path).unwrap(), editor.to_string());
        install(dir, &binary).unwrap();
        let settings = Config::read(path, false).unwrap();
        let allow = settings
            .doc
            .pointer("/permissions/allow")
            .unwrap()
            .as_array()
            .unwrap();
        for i in [7, 8] {
            assert!(!allow.contains(&json!(AGY_BRIDGE_ALLOW_RULES[i])));
        }
        assert_eq!(
            settings.doc["permissions"]["ask"],
            editor["permissions"]["ask"]
        );
        assert_eq!(
            settings.doc["permissions"]["deny"],
            editor["permissions"]["deny"]
        );
    }
}
