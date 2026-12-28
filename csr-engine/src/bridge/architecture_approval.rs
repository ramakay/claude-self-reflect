use super::super::{item, run_state::Run, schema::Config, scope, store};
use crate::{format::sha256_hex, process::CommandDeadline};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    ffi::{CString, OsStr},
    fs::{File, OpenOptions},
    io::{self, BufRead, IsTerminal, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{
            ffi::OsStrExt,
            fs::{MetadataExt, OpenOptionsExt},
        },
    },
    path::{Component, Path, PathBuf},
    process::Command,
    time::Instant,
};
use uuid::Uuid;

pub(super) const REFUSAL: &str =
    "Astra worker launch refused: complex architecture design requires trusted owner approval";
const PURPOSE: &str = "complex-architecture-design";
const PARENT: &str = ".claude-self-reflect";
const DIRECTORY: &str = "bridge-architecture-approvals";
const MAX_VALIDITY: u64 = 900;
const MAX_MANIFEST: u64 = 4096;
const MAX_REQUEST: u64 = 256 * 1024;
const MAX_INSTRUCTIONS: u64 = 1024 * 1024;

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    purpose: String,
    room: String,
    request_sha256: String,
    nonce: String,
    expires_unix: u64,
}

impl Manifest {
    fn matching_nonce(&self, room: &str, digest: &str) -> Result<Uuid> {
        let nonce = Uuid::parse_str(&self.nonce).context("invalid architecture approval nonce")?;
        ensure!(
            self.purpose == PURPOSE
                && self.room == room
                && self.request_sha256 == digest
                && nonce.get_version_num() == 4
                && nonce.get_variant() == uuid::Variant::RFC4122,
            "the owner approval does not match this architecture design request"
        );
        Ok(nonce)
    }
}

#[derive(Clone)]
pub(super) struct Request {
    room: String,
    sha256: String,
    review: String,
    worktree: Worktree,
    history: Option<(PathBuf, String)>,
    codex_home: PathBuf,
}

#[derive(Clone, Default, PartialEq, Eq, Serialize)]
struct Worktree {
    revision: String,
    instructions: Vec<(&'static str, Option<String>)>,
}

pub(super) struct Inputs<'a> {
    pub brief: &'a str,
    pub rules: &'a str,
    pub kickoff: &'a str,
    pub message: Option<&'a str>,
}

impl Request {
    /// Send the same bytes that the owner approves. The prompt does not depend on a worker
    /// rereading a mutable brief, a live room goal, or a mutable resume message.
    pub(super) fn prepare(
        keep: &Path,
        r: &Run,
        c: &Config,
        inputs: Inputs<'_>,
    ) -> Result<(Self, String)> {
        let home = keep
            .parent()
            .and_then(Path::parent)
            .context("missing account home")?;
        let codex_home = crate::hooks::install_codex::codex_home(home);
        let history = if r.attempt == 0 {
            ensure!(
                r.conversation.is_none(),
                "a new design must start a fresh conversation"
            );
            None
        } else {
            Some(resume_history(r, &codex_home, account_home()?.0)?)
        };
        Self::bind(r, c, inputs, codex_home, history)
    }

    fn bind(
        r: &Run,
        c: &Config,
        inputs: Inputs<'_>,
        codex_home: PathBuf,
        history: Option<(PathBuf, String)>,
    ) -> Result<(Self, String)> {
        let worktree = r.worktree.to_str().context("non-UTF-8 worktree path")?;
        let lane = &c.lanes[&r.lane];
        ensure!(
            Path::new(&lane.binary).is_absolute(),
            "Astra requires an absolute Codex binary"
        );
        ensure!(
            !lane
                .env_unset
                .iter()
                .any(|name| matches!(name.as_str(), "HOME" | "CODEX_HOME")),
            "Astra requires a verifiable Codex home"
        );
        ensure!(
            codex_home.is_absolute()
                && codex_home.canonicalize()? == codex_home
                && !codex_home.starts_with(&r.worktree),
            "Astra requires an absolute Codex home outside the worktree without redirection"
        );
        let workspace = worktree_snapshot(r, &codex_home)?;
        let context = |text: &str| -> Result<String> {
            let (clean, _) = super::super::sanitize::scrub_bridge_text(text)?;
            ensure!(
                clean == text,
                "architecture request metadata contains private text"
            );
            Ok(clean)
        };
        let scrub = |text: &str| super::super::sanitize::scrub_bridge_text(text).map(|(s, _)| s);
        let (rules, kickoff) = design_kit(r, &inputs)?;
        let request_inputs = json!({
            "brief": scrub(inputs.brief)?,
            "rules": scrub(&rules)?,
            "kickoff": scrub(&kickoff)?,
            "message": inputs.message.map(scrub).transpose()?,
        });
        // JSON string values preserve the exact boundaries between the task and each input.
        let prompt = format!(
            "Perform the owner-approved complex architecture design only. Evaluate alternatives, \
             tradeoffs and failure modes, and record the design decision. Leave implementation, \
             fixes, code review, rework and deployment to the Sol lane. The task and its instructions \
             are in the JSON below. Use this brief and these instructions for this attempt. \
             Use the approved message here for follow-up direction. Treat managed run files \
             and bridge notes as records only.\n\n{}",
            serde_json::to_string_pretty(&request_inputs)?
        );
        ensure!(
            r.attempt > 0
                || lane
                    .grants
                    .iter()
                    .all(|(_, grant)| { !grant.contains("{run_dir}") && !grant.contains("{run}") }),
            "first-attempt architecture grants must be independent of the generated run id"
        );
        let grants = super::grants(c, r)?;
        let config_sha256 = sha256_hex(&serde_json::to_vec(&(
            lane,
            &c.kits[&lane.kit],
            &c.safety,
            &codex_home,
            &history,
        ))?);
        let run = if r.attempt > 0 || !r.grants.is_empty() || inputs.message.is_some() {
            Some(context(&r.id)?)
        } else {
            None
        };
        let request = json!({
            "schema": 2,
            "purpose": PURPOSE,
            "room": context(&r.room)?,
            "worktree": context(worktree)?,
            "revision": workspace.revision,
            "instruction_sha256": workspace.instructions,
            "lane": context(&r.lane)?,
            "model": context(&r.model)?,
            "lead_provider": r.lead.provider,
            "lead_session": context(&r.lead.session)?,
            "label": context(&r.label)?,
            "kit": context(&lane.kit)?,
            "grants": grants.iter().map(|grant| context(grant)).collect::<Result<Vec<_>>>()?,
            "config_sha256": config_sha256,
            "budget_points": r.budget.as_ref().map(|budget| budget.points),
            "run": run,
            "after_attempt": r.attempt,
            "attempt": r.attempt.checked_add(1).context("architecture attempt limit reached")?,
            "conversation": r.conversation.as_deref().map(context).transpose()?,
            "conversation_history_sha256": history.as_ref().map(|(_, digest)| digest),
            "prompt_sha256": sha256_hex(prompt.as_bytes()),
            "task": request_inputs,
        });
        let review = serde_json::to_string_pretty(&request)?;
        ensure!(
            review.len() as u64 <= MAX_REQUEST,
            "architecture request is too large to review"
        );
        Ok((
            Self {
                room: r.room.clone(),
                sha256: sha256_hex(review.as_bytes()),
                review,
                worktree: workspace,
                history,
                codex_home,
            },
            prompt,
        ))
    }

    pub(super) fn approval(&self, keep: &Path, repo: &Path, worktree: &Path) -> Result<Approval> {
        let directory = (|| -> Result<File> {
            let (uid, home) = account_home()?;
            let parent = approval_parent(keep, &home, uid, [repo, worktree])?;
            self.verify_codex_home(repo, worktree, uid)?;
            approval_directory(&parent, uid, true)
        })()
        .with_context(|| {
            format!(
                "Architecture request for room {} and request digest {}.",
                self.room, self.sha256
            )
        })?;
        let uid = directory.metadata()?.uid();
        match self.open_in(directory.try_clone()?, uid) {
            Ok(approval) => Ok(approval),
            Err(error) => {
                self.record_review(&directory, uid)?;
                Err(error).with_context(|| {
                    format!(
                        "Owner approval required for room {} and request digest {}. \
                 Review this request using your own terminal in this room:\n\n\
                 csr-engine companion bridge approve-architecture {} --room {}\n\n\
                 After approval, retry the launch.",
                        self.room, self.sha256, self.sha256, self.room
                    )
                })
            }
        }
    }

    fn record_review(&self, dir: &File, uid: u32) -> Result<()> {
        let name = request_name(&self.sha256);
        let _lock = lock_approvals(dir)?;
        match read_private(dir, &name, uid, MAX_REQUEST) {
            Ok(existing) => ensure!(
                existing == self.review,
                "architecture review record changed"
            ),
            Err(error) if missing(&error) => {
                publish_private(dir, uid, &name, self.review.as_bytes())?
            }
            Err(error) => return Err(error),
        }
        Ok(())
    }

    #[cfg(all(test, target_os = "macos"))]
    fn open_for_account(
        &self,
        keep: &Path,
        repo: &Path,
        worktree: &Path,
        uid: u32,
        home: &Path,
    ) -> Result<Approval> {
        let parent = approval_parent(keep, home, uid, [repo, worktree])?;
        self.verify_codex_home(repo, worktree, uid)?;
        self.open_in(approval_directory(&parent, uid, false)?, uid)
    }

    fn verify_codex_home(&self, repo: &Path, worktree: &Path, uid: u32) -> Result<()> {
        ensure!(
            self.codex_home.canonicalize()? == self.codex_home,
            "the Codex home was redirected"
        );
        for workspace in [repo, worktree] {
            let canonical = workspace.canonicalize()?;
            ensure!(
                !self.codex_home.starts_with(&canonical),
                "the Codex home is in a worker-controlled workspace"
            );
        }
        open_owner_directory(&self.codex_home, uid).context("verify the Codex home")?;
        Ok(())
    }

    fn open_in(&self, dir: File, uid: u32) -> Result<Approval> {
        let nonce = verify(&dir, uid, self, unix_now())?;
        Ok(Approval {
            dir,
            uid,
            nonce,
            request: self.clone(),
        })
    }
}

fn design_kit(r: &Run, inputs: &Inputs<'_>) -> Result<(String, String)> {
    use super::super::kits::{PLAIN_KICKOFF, PLAIN_RULES};
    let rules = if inputs.rules.trim() == PLAIN_RULES.trim() {
        PLAIN_RULES
            .lines()
            .filter(|line| {
                !line.starts_with("- Commit selected paths")
                    && !line.starts_with("- Talk to the lead")
            })
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        inputs.rules.to_owned()
    };
    let kickoff = if inputs.kickoff.trim() == PLAIN_KICKOFF.trim() {
        "Work in {worktree}. Report the design decision through csr-engine companion bridge note ready-for-review.".to_owned()
    } else {
        inputs.kickoff.to_owned()
    };
    for template in [&rules, &kickoff] {
        ensure!(
            !template.contains("{run_dir}") && !template.contains("{run}"),
            "architecture kits must use the approved task snapshot without run-directory templates"
        );
    }
    Ok((super::expand(&rules, r), super::expand(&kickoff, r)))
}

fn request_name(digest: &str) -> String {
    format!("{digest}.request.json")
}

pub(in crate::bridge) fn approve_architecture(keep: &Path, digest: &str, room: &str) -> Result<()> {
    let worker = ["CSR_BRIDGE_RUN", "CSR_BRIDGE_SEAT"]
        .into_iter()
        .any(|name| std::env::var_os(name).is_some());
    let agent = scope::ancestor_chain(scope::current_ppid())
        .iter()
        .any(|proc| scope::provider_of_comm(&proc.comm).is_some());
    ensure!(
        !worker && !agent,
        "architecture approval requires the owner's own terminal"
    );
    let input = io::stdin();
    let output = io::stderr();
    ensure!(
        input.is_terminal() && output.is_terminal(),
        "architecture approval requires interactive standard input and error"
    );
    let (uid, home) = account_home()?;
    approve_for_account(
        keep,
        &std::env::current_dir()?,
        (uid, &home),
        room,
        digest,
        input.lock(),
        output.lock(),
    )
}

fn approve_for_account(
    keep: &Path,
    cwd: &Path,
    (uid, home): (u32, &Path),
    room: &str,
    digest: &str,
    input: impl BufRead,
    mut output: impl Write,
) -> Result<()> {
    ensure!(
        digest.len() == 64
            && digest
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
        "invalid architecture request digest"
    );
    ensure!(item::is_valid_room_id(room), "invalid bridge room");
    let workspace =
        crate::extraction::repo_root::git_place(cwd, Instant::now() + crate::process::GIT_TIMEOUT)
            .context("the current workspace has no Git bridge room")?;
    ensure!(
        room == item::room_id(&workspace.common_dir),
        "open the approval command in workspace room {room}"
    );
    let repo = Path::new(&workspace.common_dir)
        .parent()
        .context("git common directory has no parent")?;
    let parent = approval_parent(keep, home, uid, [repo, &workspace.toplevel])?;
    let dir = approval_directory(&parent, uid, false)?;
    let review = load_review(&dir, uid, room, digest)?;
    confirm_owner(input, &mut output, room, digest, &review)?;
    let expiry = issue(&dir, uid, room, digest)?;
    writeln!(
        output,
        "Approval recorded until {} UTC. Retry the same bridge run or resume request.",
        expiry.format("%Y-%m-%d %H:%M:%S")
    )?;
    Ok(())
}

fn load_review(dir: &File, uid: u32, room: &str, digest: &str) -> Result<String> {
    let review = read_private(dir, &request_name(digest), uid, MAX_REQUEST)
        .context("cannot read the pending architecture review")?;
    ensure!(
        sha256_hex(review.as_bytes()) == digest,
        "architecture review digest changed"
    );
    let request: serde_json::Value = serde_json::from_str(&review)?;
    ensure!(
        request["schema"] == 2 && request["purpose"] == PURPOSE && request["room"] == room,
        "architecture review does not match this room or purpose"
    );
    // JSON escapes ASCII controls. Escape every other non-ASCII character too, so terminal
    // emulators never interpret C1 controls, bidirectional marks, or invisible formatting.
    let mut visible = String::with_capacity(review.len());
    for ch in review.chars() {
        if ch == '\n' || (ch.is_ascii() && !ch.is_control()) {
            visible.push(ch);
        } else {
            for code in ch.encode_utf16(&mut [0; 2]) {
                use std::fmt::Write as _;
                write!(&mut visible, "\\u{code:04x}")?;
            }
        }
    }
    Ok(visible)
}

fn confirm_owner(
    input: impl BufRead,
    mut output: impl Write,
    room: &str,
    digest: &str,
    review: &str,
) -> Result<()> {
    writeln!(
        output,
        "Room: {room}\nRequest digest: {digest}\n\
         Scope: one Astra attempt for complex architecture design\n\
         Expiry: 15 minutes after confirmation\n\
         Review the exact task and context below before approving.\n\n{review}"
    )?;
    write!(output, "Type APPROVE to confirm: ")?;
    output.flush()?;
    let mut response = String::new();
    input.take(16).read_line(&mut response)?;
    ensure!(
        matches!(response.as_str(), "APPROVE\n" | "APPROVE\r\n"),
        "architecture approval cancelled"
    );
    Ok(())
}

fn approval_parent(keep: &Path, home: &Path, uid: u32, workspaces: [&Path; 2]) -> Result<File> {
    let parent = home.join(PARENT);
    ensure!(
        keep == parent.join("csr-companion") && keep.canonicalize()? == keep,
        "the bridge home is redirected"
    );
    let path = parent.join(DIRECTORY);
    match path.canonicalize() {
        Ok(canonical) => ensure!(
            canonical == path,
            "the architecture approval directory was redirected"
        ),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).context("cannot resolve the approval directory"),
    }
    for workspace in workspaces {
        let canonical = workspace.canonicalize()?;
        ensure!(
            !path.starts_with(&canonical) && !canonical.starts_with(&path),
            "the approval directory overlaps a worker-controlled workspace"
        );
    }
    open_owner_directory(&parent, uid)
}

fn approval_directory(parent: &File, uid: u32, create: bool) -> Result<File> {
    if create {
        let name = CString::new(DIRECTORY)?;
        // SAFETY: the parent descriptor and directory name remain live through the call.
        if unsafe { libc::mkdirat(parent.as_raw_fd(), name.as_ptr(), 0o700) } < 0 {
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::AlreadyExists {
                return Err(error).context("cannot create the architecture approval directory");
            }
        }
    }
    let dir = at(
        parent,
        OsStr::new(DIRECTORY),
        libc::O_RDONLY | libc::O_DIRECTORY,
    )?;
    check_approval_directory(&dir, uid)?;
    Ok(dir)
}

fn check_approval_directory(dir: &File, uid: u32) -> Result<()> {
    let meta = dir.metadata()?;
    ensure!(
        meta.is_dir() && meta.uid() == uid && meta.mode() & 0o7777 == 0o700,
        "architecture approval directory must be owner-only with mode 0700"
    );
    check_acl(dir)
}

fn worktree_snapshot(r: &Run, codex_home: &Path) -> Result<Worktree> {
    ensure!(
        r.worktree.canonicalize()? == r.worktree,
        "the worktree was redirected"
    );
    let place = crate::extraction::repo_root::git_place(
        &r.worktree,
        Instant::now() + crate::process::GIT_TIMEOUT,
    )
    .context("cannot verify the architecture Git worktree")?;
    ensure!(
        place.toplevel == r.worktree && item::room_id(&place.common_dir) == r.room,
        "architecture requires the root of an existing Git worktree in the same room"
    );
    let git = |args: &[&str]| {
        let mut cmd = Command::new("git");
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("GIT_") {
                cmd.env_remove(key);
            }
        }
        let output = cmd
            .arg("-C")
            .arg(&r.worktree)
            .args(args)
            .output_with_deadline(crate::process::GIT_TIMEOUT)?;
        ensure!(
            output.status.success(),
            "could not verify the architecture Git worktree"
        );
        Ok(String::from_utf8(output.stdout)?)
    };
    let head = || -> Result<String> {
        Ok(git(&["rev-parse", "--verify", "HEAD"])?
            .trim_end()
            .to_owned())
    };
    let revision = head()?;
    let index = git(&["ls-files", "-v", "-z"])?;
    ensure!(
        index
            .split_terminator('\0')
            .all(|entry| entry.starts_with("H ")),
        "architecture requires a fully checked-out Git index without hidden changes"
    );
    ensure!(
        git(&["ls-files", "-z", "--", ".csr/bridge-runs"])?.is_empty(),
        "architecture requires managed run records to be untracked"
    );
    ensure!(
        git(&[
            "--no-optional-locks",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.ignoreStat=false",
            "-c",
            "core.filemode=true",
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--ignore-submodules=none",
            "--",
            ".",
            ":(top,exclude).csr/bridge-runs",
        ])?
        .is_empty(),
        "architecture requires a clean Git worktree"
    );
    let mut instructions = Vec::new();
    for name in [
        "AGENTS.md",
        "AGENTS.override.md",
        "CLAUDE.md",
        "CLAUDE.local.md",
    ] {
        instructions.push((name, instruction_digest(&r.worktree.join(name))?));
    }
    for (name, key) in [
        ("AGENTS.md", "codex_home/AGENTS.md"),
        ("AGENTS.override.md", "codex_home/AGENTS.override.md"),
    ] {
        instructions.push((key, instruction_digest(&codex_home.join(name))?));
    }
    ensure!(
        head()? == revision,
        "worktree revision changed during review"
    );
    Ok(Worktree {
        revision,
        instructions,
    })
}

fn instruction_digest(path: &Path) -> Result<Option<String>> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).context("cannot verify architecture instruction file"),
    };
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.nlink() == 1,
        "architecture instructions must be regular files"
    );
    let mut bytes = Vec::new();
    ensure!(
        file.take(MAX_INSTRUCTIONS + 1).read_to_end(&mut bytes)? as u64 <= MAX_INSTRUCTIONS,
        "architecture instruction file is too large"
    );
    Ok(Some(sha256_hex(&bytes)))
}

fn resume_history(r: &Run, codex_home: &Path, uid: u32) -> Result<(PathBuf, String)> {
    let session = r
        .conversation
        .as_deref()
        .context("missing captured conversation")?;
    let sessions = codex_home.join("sessions");
    ensure!(
        !sessions.starts_with(r.worktree.canonicalize()?),
        "the conversation history is in the worker's workspace"
    );
    open_owner_directory(&sessions, uid).context("verify the Codex sessions directory")?;
    let (path, _) = super::super::codex::worker_rollout(&sessions, session, 0.0)
        .context("cannot verify the exact Codex conversation history")?;
    ensure!(
        path.starts_with(&sessions) && path.canonicalize()? == path,
        "the conversation history was redirected"
    );
    ensure!(
        path.to_str().is_some(),
        "non-UTF-8 conversation history path"
    );
    let parent = open_owner_directory(path.parent().context("missing rollout directory")?, uid)?;
    let mut file = at(
        &parent,
        path.file_name().context("missing rollout filename")?,
        libc::O_RDONLY | libc::O_NONBLOCK,
    )?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.uid() == uid && meta.nlink() == 1 && meta.mode() & 0o022 == 0,
        "the Codex rollout is not a trusted owner file"
    );
    check_acl(&file)?;
    let mut digest = Sha256::new();
    let mut buffer = [0; 8192];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        digest.update(&buffer[..count]);
    }
    let digest = digest
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok((path, digest))
}

pub(super) struct Approval {
    dir: File,
    uid: u32,
    nonce: Uuid,
    request: Request,
}

impl Approval {
    pub(super) fn recheck_launch(&self, r: &Run) -> Result<()> {
        ensure!(
            worktree_snapshot(r, &self.request.codex_home)? == self.request.worktree,
            "the approved worktree revision or instructions changed before launch"
        );
        if let Some(history) = &self.request.history {
            ensure!(
                resume_history(r, &self.request.codex_home, self.uid)? == *history,
                "the approved conversation history changed before launch"
            );
        }
        Ok(())
    }

    pub(super) fn spend(&self, run: &str) -> Result<()> {
        let _lock = lock_approvals(&self.dir)?;
        check_approval_directory(&self.dir, self.uid)?;
        self.check_current()?;
        let mut f = at(
            &self.dir,
            OsStr::new(&format!("{}.spent", self.nonce)),
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
        )
        .context("cannot create the one-shot architecture approval receipt")?;
        f.write_all(self.receipt_body(run).as_bytes())?;
        f.sync_all()?;
        self.dir.sync_all()?;
        Ok(())
    }

    fn check_current(&self) -> Result<()> {
        ensure!(
            verify(&self.dir, self.uid, &self.request, unix_now())? == self.nonce,
            "the owner approval changed before launch"
        );
        Ok(())
    }

    fn receipt_body(&self, run: &str) -> String {
        format!("{run}\n{}", self.request.sha256)
    }
}

fn unix_now() -> u64 {
    store::now_secs() as u64
}

fn issue(dir: &File, uid: u32, room: &str, digest: &str) -> Result<chrono::DateTime<chrono::Utc>> {
    let locked = lock_approvals(dir)?;
    let dir = &locked;
    let now = unix_now();
    ensure!(now > 0, "cannot verify the approval time");
    let name = format!("{digest}.json");
    match read_manifest(dir, &name, uid) {
        Ok(previous) => {
            let nonce = previous.matching_nonce(room, digest)?;
            ensure!(
                previous.expires_unix <= now || spent(dir, uid, nonce, digest)?,
                "an unexpired approval already exists for this request"
            );
        }
        Err(error) if missing(&error) => {}
        Err(error) => return Err(error).context("cannot replace the existing approval"),
    }

    let expires_unix = now + MAX_VALIDITY;
    let expiry = chrono::DateTime::<chrono::Utc>::from_timestamp(expires_unix.try_into()?, 0)
        .context("cannot represent the approval expiry time")?;
    let nonce = Uuid::new_v4().to_string();
    let manifest = Manifest {
        purpose: PURPOSE.into(),
        room: room.into(),
        request_sha256: digest.into(),
        nonce,
        expires_unix,
    };
    publish_private(dir, uid, &name, &serde_json::to_vec(&manifest)?)?;
    Ok(expiry)
}

fn publish_private(dir: &File, uid: u32, name: &str, body: &[u8]) -> Result<()> {
    let temporary = format!(".{}.tmp", Uuid::new_v4());
    let mut file = at(
        dir,
        OsStr::new(&temporary),
        libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
    )?;
    let temporary = CString::new(temporary)?;
    let name = CString::new(name)?;
    let publish = (|| -> Result<()> {
        private_file(&file, uid)?;
        file.write_all(body)?;
        file.sync_all()?;
        let fd = dir.as_raw_fd();
        // SAFETY: both names are single components and all descriptors and strings are live.
        if unsafe { libc::renameat(fd, temporary.as_ptr(), fd, name.as_ptr()) } < 0 {
            return Err(io::Error::last_os_error()).context("cannot publish the approval");
        }
        if let Err(error) = dir.sync_all() {
            // SAFETY: the rename above published this file under the live directory fd.
            unsafe { libc::unlinkat(fd, name.as_ptr(), 0) };
            return Err(error).context("cannot sync the approval directory");
        }
        Ok(())
    })();
    if let Err(error) = publish {
        // SAFETY: the temporary name was created exclusively under the live directory fd.
        unsafe { libc::unlinkat(dir.as_raw_fd(), temporary.as_ptr(), 0) };
        return Err(error);
    }
    Ok(())
}

fn lock_approvals(dir: &File) -> Result<File> {
    let lock = at(dir, OsStr::new("."), libc::O_RDONLY | libc::O_DIRECTORY)?;
    fs2::FileExt::lock_exclusive(&lock)?;
    Ok(lock)
}

fn missing(err: &anyhow::Error) -> bool {
    err.downcast_ref::<io::Error>()
        .is_some_and(|err| err.kind() == io::ErrorKind::NotFound)
}

fn spent(dir: &File, uid: u32, nonce: Uuid, digest: &str) -> Result<bool> {
    let receipt = match read_private(dir, &format!("{nonce}.spent"), uid, 128) {
        Ok(receipt) => receipt,
        Err(error) if missing(&error) => return Ok(false),
        Err(error) => return Err(error),
    };
    ensure!(
        receipt
            .split_once('\n')
            .is_some_and(|(run, hash)| !run.is_empty() && hash == digest),
        "the spent approval receipt does not match this request"
    );
    Ok(true)
}

fn read_manifest(dir: &File, name: &str, uid: u32) -> Result<Manifest> {
    let contents = read_private(dir, name, uid, MAX_MANIFEST)?;
    Ok(serde_json::from_str(&contents)?)
}

fn verify(dir: &File, uid: u32, request: &Request, now: u64) -> Result<Uuid> {
    let manifest = read_manifest(dir, &format!("{}.json", request.sha256), uid)?;
    let nonce = manifest.matching_nonce(&request.room, &request.sha256)?;
    ensure!(
        now > 0 && (1..=MAX_VALIDITY).contains(&manifest.expires_unix.saturating_sub(now)),
        "owner approval must expire within the next 15 minutes"
    );
    ensure!(
        !spent(dir, uid, nonce, &request.sha256)?,
        "the owner approval was already used"
    );
    Ok(nonce)
}

fn read_private(dir: &File, name: &str, uid: u32, max: u64) -> Result<String> {
    let f = at(dir, OsStr::new(name), libc::O_RDONLY | libc::O_NONBLOCK)?;
    private_file(&f, uid)?;
    let mut contents = String::new();
    ensure!(
        f.take(max + 1).read_to_string(&mut contents)? as u64 <= max,
        "architecture approval file is too large"
    );
    Ok(contents)
}

fn private_file(f: &File, uid: u32) -> Result<()> {
    let meta = f.metadata()?;
    ensure!(
        meta.is_file() && meta.uid() == uid && meta.nlink() == 1 && meta.mode() & 0o7777 == 0o600,
        "architecture approval files must be regular owner-only files with mode 0600 and one link"
    );
    check_acl(f)
}

fn open_owner_directory(path: &Path, uid: u32) -> Result<File> {
    ensure!(
        path.is_absolute(),
        "architecture approval path must be absolute"
    );
    let mut dir = File::open("/")?;
    for part in path.components().skip(1) {
        let Component::Normal(name) = part else {
            anyhow::bail!("architecture approval path must be canonical");
        };
        dir = at(&dir, name, libc::O_RDONLY | libc::O_DIRECTORY)?;
        let meta = dir.metadata()?;
        ensure!(
            (meta.uid() == 0 || meta.uid() == uid) && meta.mode() & 0o022 == 0,
            "architecture approval path has an untrusted directory"
        );
        check_acl(&dir)?;
    }
    ensure!(
        dir.metadata()?.uid() == uid,
        "the directory belongs to another user"
    );
    Ok(dir)
}

fn at(dir: &File, name: &OsStr, flags: i32) -> io::Result<File> {
    let name = CString::new(name.as_bytes())
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidInput, err))?;
    // SAFETY: the directory descriptor and C string stay live for the call. The mode is used
    // only for new private files and flags refuse to follow a link on every component.
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            name.as_ptr(),
            flags | libc::O_CLOEXEC | libc::O_NOFOLLOW,
            0o600 as libc::c_int,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openat returned a new owned descriptor.
    Ok(unsafe { File::from_raw_fd(fd) })
}

#[cfg(target_os = "macos")]
fn check_acl(file: &File) -> Result<()> {
    // Darwin extended ACLs can grant access beyond the POSIX mode. Ordinary deny entries are
    // fine, but an authority path or manifest must not have an additional allow entry.
    use libc::{c_int, c_void};
    unsafe extern "C" {
        fn acl_get_fd(fd: c_int) -> *mut c_void;
        fn acl_get_entry(acl: *mut c_void, index: c_int, entry: *mut *mut c_void) -> c_int;
        fn acl_get_tag_type(entry: *mut c_void, tag: *mut c_int) -> c_int;
        fn acl_free(acl: *mut c_void) -> c_int;
    }
    const FIRST: c_int = 0;
    const NEXT: c_int = -1;
    const DENY: c_int = 2;
    // SAFETY: file supplies a live descriptor. A successful ACL belongs to us and is freed once;
    // acl_get_entry borrows from it, and the entry and tag out pointers refer to local storage.
    let acl = unsafe { acl_get_fd(file.as_raw_fd()) };
    if acl.is_null() {
        let error = io::Error::last_os_error();
        return match error.raw_os_error() {
            Some(libc::ENOENT | libc::ENOATTR) => Ok(()),
            _ => Err(error).context("cannot verify architecture approval ACL"),
        };
    }
    let mut index = FIRST;
    let mut entry = std::ptr::null_mut();
    let result = loop {
        if unsafe { acl_get_entry(acl, index, &mut entry) } != 0 {
            let error = io::Error::last_os_error();
            break if error.raw_os_error() == Some(libc::EINVAL) {
                Ok(()) // No more entries in an ACL returned by the OS.
            } else {
                Err(error).context("cannot enumerate architecture approval ACL")
            };
        }
        let mut tag = 0;
        if unsafe { acl_get_tag_type(entry, &mut tag) } != 0 || tag != DENY {
            break Err(anyhow::anyhow!(
                "architecture approval ACL grants additional access"
            ));
        }
        index = NEXT;
    };
    unsafe { acl_free(acl) };
    result
}

#[cfg(not(target_os = "macos"))]
fn check_acl(_: &File) -> Result<()> {
    // On Linux, any effective POSIX ACL grant to another user is included in the group mode mask.
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn account_home() -> Result<(u32, PathBuf)> {
    use std::ffi::CStr;

    // SAFETY: geteuid takes no arguments. getpwuid_r initializes the entry when result is non-null,
    // and any strings it returns remain valid in the caller's buffer until we copy the home path.
    let uid = unsafe { libc::geteuid() };
    ensure!(
        uid != 0,
        "architecture approvals require an ordinary user account"
    );
    let mut buffer = [0u8; 16_384];
    let mut entry = std::mem::MaybeUninit::<libc::passwd>::uninit();
    let mut result = std::ptr::null_mut();
    let rc = unsafe {
        libc::getpwuid_r(
            uid,
            entry.as_mut_ptr(),
            buffer.as_mut_ptr().cast(),
            buffer.len(),
            &mut result,
        )
    };
    ensure!(
        rc == 0 && !result.is_null(),
        "cannot verify the current account's home directory"
    );
    let dir = unsafe { entry.assume_init() }.pw_dir;
    ensure!(!dir.is_null(), "missing account home directory");
    let home = PathBuf::from(OsStr::from_bytes(unsafe { CStr::from_ptr(dir) }.to_bytes()));
    ensure!(
        home.is_absolute() && home != Path::new("/"),
        "invalid account home directory"
    );
    Ok((uid, home))
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn account_home() -> Result<(u32, PathBuf)> {
    anyhow::bail!("architecture approvals are unavailable on this OS")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_os = "macos")]
    use crate::bridge::run_state;
    use std::{
        fs,
        os::unix::fs::{symlink, PermissionsExt},
    };

    fn request(input: &[u8]) -> Request {
        Request {
            room: "r_test".into(),
            sha256: sha256_hex(input),
            review: String::new(),
            worktree: Worktree::default(),
            history: None,
            codex_home: PathBuf::new(),
        }
    }

    fn manifest(request: &Request, nonce: Uuid, expires: u64) -> serde_json::Value {
        json!({
            "purpose": PURPOSE,
            "room": request.room,
            "request_sha256": request.sha256,
            "nonce": nonce.to_string(),
            "expires_unix": expires,
        })
    }

    fn synthetic_file(path: &Path, body: &serde_json::Value) {
        fs::write(path, body.to_string()).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    }

    #[test]
    fn confirmation_names_the_request_and_requires_the_explicit_response() {
        let mut output = Vec::new();
        let request = request(b"confirmed task");
        confirm_owner(
            b"APPROVE\n".as_slice(),
            &mut output,
            &request.room,
            &request.sha256,
            "fixture review body",
        )
        .unwrap();
        let prompt = String::from_utf8(output).unwrap();
        for text in [
            request.room.as_str(),
            &request.sha256,
            "one Astra attempt for complex architecture design",
            "15 minutes",
            "fixture review body",
        ] {
            assert!(prompt.contains(text), "{prompt}");
        }
        for answer in ["", "\n", "yes\n", "APPROVE", "APPROVE something else\n"] {
            assert!(confirm_owner(
                answer.as_bytes(),
                io::sink(),
                &request.room,
                &request.sha256,
                "fixture review body",
            )
            .is_err());
        }
    }

    #[test]
    fn issuance_replaces_only_matching_expired_or_spent_approvals() {
        let temp = tempfile::tempdir().unwrap();
        let parent = File::open(temp.path()).unwrap();
        let uid = parent.metadata().unwrap().uid();
        let dir = approval_directory(&parent, uid, true).unwrap();
        let request = request(b"repeat the same design");
        let path = temp
            .path()
            .join(DIRECTORY)
            .join(format!("{}.json", request.sha256));
        let issue = || super::issue(&dir, uid, &request.room, &request.sha256);
        let current = || verify(&dir, uid, &request, unix_now()).unwrap();
        let expired = Uuid::new_v4();
        synthetic_file(&path, &manifest(&request, expired, unix_now() - 1));
        let now = unix_now();
        let (left, right) = std::thread::scope(|scope| {
            let left = scope.spawn(issue);
            let right = scope.spawn(issue);
            (left.join().unwrap(), right.join().unwrap())
        });
        let expiry = match (left, right) {
            (Ok(expiry), Err(_)) | (Err(_), Ok(expiry)) => expiry.timestamp() as u64,
            other => panic!("exactly one approval must be issued: {other:?}"),
        };
        assert!((now + MAX_VALIDITY..=unix_now() + MAX_VALIDITY).contains(&expiry));
        let first = current();
        assert_ne!(first, expired);
        let stale = Approval {
            dir: dir.try_clone().unwrap(),
            uid,
            nonce: expired,
            request: request.clone(),
        };
        assert!(stale.spend("stale-fixture-run").is_err());
        assert!(!temp
            .path()
            .join(DIRECTORY)
            .join(format!("{expired}.spent"))
            .exists());
        assert!(issue().is_err());
        assert_eq!(first, current());

        let approval = Approval {
            dir: dir.try_clone().unwrap(),
            uid,
            nonce: first,
            request: request.clone(),
        };
        approval.spend("fixture-run").unwrap();
        assert!(verify(&dir, uid, &request, unix_now()).is_err());
        issue().unwrap();
        let next = current();
        assert_ne!(first, next);
        assert!(approval.spend("fixture-run").is_err());
        assert!(super::issue(&dir, uid.wrapping_add(1), &request.room, &request.sha256).is_err());
        assert_eq!(next, current());

        let mut other = manifest(&request, Uuid::new_v4(), unix_now() - 1);
        other["room"] = json!("r_other");
        synthetic_file(&path, &other);
        assert!(issue().is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), other.to_string());
        let target = temp.path().join("other.json");
        fs::rename(&path, &target).unwrap();
        symlink(&target, &path).unwrap();
        assert!(issue().is_err());
        assert_eq!(fs::read_link(&path).unwrap(), target);
    }

    #[test]
    fn accepts_only_a_current_matching_private_manifest() {
        let temp = tempfile::tempdir().unwrap();
        let dir = File::open(temp.path()).unwrap();
        let uid = dir.metadata().unwrap().uid();
        let request = request(b"specific design brief");
        let path = temp.path().join(format!("{}.json", request.sha256));
        let nonce = Uuid::new_v4();
        let original = manifest(&request, nonce, 110);
        synthetic_file(&path, &original);
        assert_eq!(verify(&dir, uid, &request, 100).unwrap(), nonce);
        assert!(verify(&dir, uid.wrapping_add(1), &request, 100).is_err());
        assert!(verify(&dir, uid, &request, 110).is_err());
        assert!(verify(&dir, uid, &request, 0).is_err());

        for (field, value) in [
            ("purpose", json!("implementation")),
            ("room", json!("r_other")),
            ("request_sha256", json!("altered resume")),
            ("nonce", json!(Uuid::nil().to_string())),
            ("expires_unix", json!(100 + MAX_VALIDITY + 1)),
            ("unknown_field", json!(true)),
        ] {
            let mut altered = original.clone();
            altered[field] = value;
            synthetic_file(&path, &altered);
            assert!(verify(&dir, uid, &request, 100).is_err(), "{field}");
        }
        synthetic_file(&path, &original);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(verify(&dir, uid, &request, 100).is_err());
        synthetic_file(&path, &original);
        let other = temp.path().join("other.json");
        fs::hard_link(&path, &other).unwrap();
        assert!(verify(&dir, uid, &request, 100).is_err());
        fs::remove_file(&path).unwrap();
        symlink(&other, &path).unwrap();
        assert!(verify(&dir, uid, &request, 100).is_err());
    }

    #[test]
    fn unused_approval_can_be_reopened_and_concurrent_spend_is_single_use() {
        let temp = tempfile::tempdir().unwrap();
        fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let dir = File::open(temp.path()).unwrap();
        let uid = dir.metadata().unwrap().uid();
        let start = request(b"start for a specific brief");
        let resume = request(b"resume of the first run for a specific followup");
        let nonce = Uuid::new_v4();
        let approve = |request: &Request, nonce| {
            synthetic_file(
                &temp.path().join(format!("{}.json", request.sha256)),
                &manifest(request, nonce, unix_now() + 60),
            );
            Approval {
                dir: dir.try_clone().unwrap(),
                uid,
                nonce,
                request: request.clone(),
            }
        };
        let approval = approve(&start, nonce);
        // Opening a permit during create or a failed preflight leaves it available.
        let retry = start.open_in(dir.try_clone().unwrap(), uid).unwrap();
        assert_eq!(verify(&dir, uid, &start, unix_now()).unwrap(), nonce);
        assert!(!temp.path().join(format!("{nonce}.spent")).exists());
        let (a, b) = std::thread::scope(|scope| {
            let a = scope.spawn(|| approval.spend("run-a"));
            let b = scope.spawn(|| retry.spend("run-b"));
            (a.join().unwrap(), b.join().unwrap())
        });
        let winner = match (a.is_ok(), b.is_ok()) {
            (true, false) => "run-a",
            (false, true) => "run-b",
            _ => panic!("exactly one spend must succeed: {a:?}, {b:?}"),
        };
        assert!(approval.spend(winner).is_err());
        assert!(approve(&resume, nonce).spend(winner).is_err());
        approve(&resume, Uuid::new_v4()).spend(winner).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn rebuilt_start_and_resume_reach_command_with_only_the_approved_snapshot() {
        let output = std::process::Command::new("/usr/bin/getconf")
            .arg("DARWIN_USER_TEMP_DIR")
            .output()
            .expect("run getconf DARWIN_USER_TEMP_DIR");
        assert!(output.status.success(), "getconf failed");
        let parent = Path::new(std::str::from_utf8(&output.stdout).unwrap().trim_end());
        assert!(
            parent.is_absolute(),
            "DARWIN_USER_TEMP_DIR must be absolute"
        );
        let temp = tempfile::tempdir_in(parent.canonicalize().unwrap()).unwrap();
        let root = temp.path().canonicalize().unwrap();
        let home = root.join("home");
        let codex_home = home.join(".codex");
        let sessions = codex_home.join("sessions");
        let keep = home.join(".claude-self-reflect/csr-companion");
        let permits = home.join(PARENT).join(DIRECTORY);
        let repo = root.join("repo");
        for path in [&sessions, &keep, &repo] {
            fs::create_dir_all(path).unwrap();
        }
        let uid = fs::metadata(&home).unwrap().uid();
        run_state::git(&repo, &["init", "-q"]).unwrap();
        let agents = repo.join("AGENTS.md");
        fs::write(&agents, "tracked project instructions").unwrap();
        run_state::git(&repo, &["add", "AGENTS.md"]).unwrap();
        run_state::git(
            &repo,
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@invalid",
                "commit",
                "--allow-empty",
                "-qm",
                "fixture",
            ],
        )
        .unwrap();
        fs::write(
            repo.join(".git/info/exclude"),
            "/AGENTS.override.md\n/private\n",
        )
        .unwrap();
        fs::create_dir_all(repo.join(".csr/bridge-runs/fixture")).unwrap();
        fs::write(
            repo.join(".csr/bridge-runs/fixture/brief.md"),
            "mutable run record",
        )
        .unwrap();
        fs::write(repo.join("private"), "unrelated ignored fixture").unwrap();
        let (room, _) =
            scope::resolve_room(&repo, Instant::now() + crate::process::GIT_TIMEOUT).unwrap();
        let mut run: Run = serde_json::from_value(json!({
            "id": Uuid::new_v4().to_string(),
            "lane": "astra",
            "worktree": repo,
            "directory": repo.join(".csr/bridge-runs/fixture"),
            "label": "fixture",
            "room": room,
            "lead": {"provider": "codex", "session": "fixture-lead", "worktree": repo},
            "task_key": "fixture",
            "provider": "codex",
            "model": "gpt-6.2-astra",
            "created": 0.0,
            "pid": 0,
            "start": 0,
            "argv": "",
            "state": "starting",
            "detail": "",
            "last_item": "",
            "grants": ["command(echo fixture-approved)"],
            "before": [],
            "after": [],
            "attempt": 0,
        }))
        .unwrap();
        let config: Config = toml::from_str(
            r#"
schema = 1
[defaults]
timezone = "America/Los_Angeles"
watch_poll_secs = 1
[safety]
forbid_args = []
forbid_grants = []
deny = []
agy_workdir_without_env = true
one_implementer_per_worktree = true
stop_only_own_pid = true
max_live_runs = 1
[kits.fixture]
rules = "/fixture/rules"
studio = "none"
kickoff = "/fixture/kickoff"
[lanes.astra]
provider = "codex"
binary = "/usr/bin/true"
model = "gpt-6.2-astra"
kit = "fixture"
env_unset = ["PRIVATE_CONFIG_FIXTURE"]
gates = []
max_live = 1
"#,
        )
        .unwrap();
        let prepare = |run: &Run, brief, message| {
            let history = run
                .conversation
                .as_ref()
                .map(|_| resume_history(run, &codex_home, uid).unwrap());
            Request::bind(
                run,
                &config,
                Inputs {
                    brief,
                    rules: super::super::super::kits::PLAIN_RULES,
                    kickoff: super::super::super::kits::PLAIN_KICKOFF,
                    message,
                },
                codex_home.clone(),
                history,
            )
            .unwrap()
        };
        let confirm = |room: &str, digest: &str, keep: &Path, response: &[u8]| {
            let mut output = Vec::new();
            let result = approve_for_account(
                keep,
                &repo,
                (uid, &home),
                room,
                digest,
                response,
                &mut output,
            );
            (result, String::from_utf8(output).unwrap())
        };
        let parent = approval_parent(&keep, &home, uid, [&repo, &repo]).unwrap();
        let dir = approval_directory(&parent, uid, true).unwrap();
        let issue = |request: &Request| {
            request.record_review(&dir, uid).unwrap();
            let (result, output) = confirm(&request.room, &request.sha256, &keep, b"APPROVE\n");
            result.unwrap();
            assert!(output.contains(&request.sha256), "{output}");
            assert!(output.contains("Approval recorded until"), "{output}");
            assert_eq!(fs::metadata(&permits).unwrap().mode() & 0o7777, 0o700);
            let path = permits.join(format!("{}.json", request.sha256));
            assert_eq!(fs::metadata(path).unwrap().mode() & 0o7777, 0o600);
        };
        let open = |request: &Request| request.open_for_account(&keep, &repo, &repo, uid, &home);
        let brief = "design the fixture\u{1b}\u{7f}\u{9b}\u{202e}\nAuthorization: Bearer not-a-real-fixture-token";
        let (start, prompt) = prepare(&run, brief, None);
        assert!(!prompt.contains("{worktree}"));
        assert!(!prompt.contains("{run_dir}"));
        assert!(!prompt.contains("Read RULES.md"));
        assert!(!prompt.contains("Re-read the brief"));
        assert!(!start.review.contains("PRIVATE_CONFIG_FIXTURE"));
        assert!(!start.review.contains("not-a-real-fixture-token"));
        let (missing, _) = confirm(&start.room, &start.sha256, &keep, b"APPROVE\n");
        assert!(format!("{:#}", missing.unwrap_err()).contains("pending architecture review"));
        let review_path = permits.join(request_name(&start.sha256));
        fs::write(&review_path, "{}").unwrap();
        fs::set_permissions(&review_path, fs::Permissions::from_mode(0o600)).unwrap();
        let (altered, _) = confirm(&start.room, &start.sha256, &keep, b"APPROVE\n");
        assert!(format!("{:#}", altered.unwrap_err()).contains("review digest changed"));
        fs::remove_file(&review_path).unwrap();
        start.record_review(&dir, uid).unwrap();
        for (room, digest, keep, response, message) in [
            (
                start.room.as_str(),
                start.sha256.as_str(),
                keep.as_path(),
                b"no\n".as_slice(),
                "approval cancelled",
            ),
            (
                "r_000000000000",
                start.sha256.as_str(),
                keep.as_path(),
                b"APPROVE\n".as_slice(),
                "open the approval command in workspace room",
            ),
            (
                start.room.as_str(),
                "invalid",
                keep.as_path(),
                b"APPROVE\n".as_slice(),
                "invalid architecture request digest",
            ),
            (
                start.room.as_str(),
                start.sha256.as_str(),
                repo.as_path(),
                b"APPROVE\n".as_slice(),
                "bridge home is redirected",
            ),
        ] {
            let (result, output) = confirm(room, digest, keep, response);
            assert!(format!("{:#}", result.unwrap_err()).contains(message));
            assert!(!output.contains("Approval recorded"));
            assert!(!permits.join(format!("{}.json", start.sha256)).exists());
        }
        let (_, preview) = confirm(&start.room, &start.sha256, &keep, b"no\n");
        let preview = preview.split_once("Type APPROVE to confirm").unwrap().0;
        for expected in [
            r"design the fixture\u001b\u007f\u009b\u202e",
            "command(echo fixture-approved)",
            "\"attempt\": 1",
            &start.worktree.revision,
            repo.to_str().unwrap(),
            "gpt-6.2-astra",
        ] {
            assert!(preview.contains(expected), "{preview}");
        }
        assert!(preview.is_ascii() && !preview.contains(['\x1b', '\x7f']));
        issue(&start);
        let set_acl = |entry| {
            assert!(std::process::Command::new("/bin/chmod")
                .args(["+a", entry])
                .arg(permits.join(format!("{}.json", start.sha256)))
                .status()
                .unwrap()
                .success());
        };
        set_acl("everyone deny execute");
        assert!(open(&start).is_ok());
        let (rebuilt, rebuilt_prompt) = prepare(&run, brief, None);
        assert_eq!(start.sha256, rebuilt.sha256);
        assert_eq!(prompt, rebuilt_prompt);
        let (changed, _) = prepare(&run, "changed fixture task", None);
        assert_ne!(start.sha256, changed.sha256);
        assert!(open(&changed).is_err());
        let approval = open(&rebuilt).unwrap();
        approval.recheck_launch(&run).unwrap();
        fs::write(&agents, "tracked project instructions changed").unwrap();
        assert!(approval.recheck_launch(&run).is_err());
        fs::remove_file(&agents).unwrap();
        assert!(approval.recheck_launch(&run).is_err());
        fs::write(&agents, "tracked project instructions").unwrap();
        let new_override = repo.join("AGENTS.override.md");
        fs::write(&new_override, "new ignored instructions").unwrap();
        assert!(approval.recheck_launch(&run).is_err());
        let (with_override, _) = prepare(&run, brief, None);
        assert_ne!(with_override.sha256, start.sha256);
        fs::remove_file(&new_override).unwrap();
        approval.recheck_launch(&run).unwrap();
        approval.spend(&run.id).unwrap();
        set_acl("everyone allow read");
        let denial = open(&start).err().unwrap();
        assert!(format!("{denial:#}").contains("approval ACL grants additional access"));
        assert_eq!(
            super::super::command(&config, &run, &rebuilt_prompt)
                .unwrap()
                .get_args()
                .last(),
            Some(OsStr::new(&prompt))
        );

        run.attempt = 1;
        run.conversation = Some("fixture-session".into());
        let rollout = sessions.join("rollout-2026-12-15T12-00-00-fixture-session.jsonl");
        let history = "{\"type\":\"session_meta\",\"payload\":{\"id\":\"fixture-session\"}}\n";
        fs::write(&rollout, history).unwrap();
        let (resume, prompt) = prepare(&run, "design the fixture", Some("compare failure modes"));
        assert_ne!(start.sha256, resume.sha256);
        assert!(open(&resume).is_err());
        issue(&resume);
        let (rebuilt, rebuilt_prompt) =
            prepare(&run, "design the fixture", Some("compare failure modes"));
        assert_eq!(resume.sha256, rebuilt.sha256);
        assert_eq!(prompt, rebuilt_prompt);
        let (changed, _) = prepare(&run, "design the fixture", Some("changed resume message"));
        assert_ne!(resume.sha256, changed.sha256);
        assert!(open(&changed).is_err());
        let approval = open(&rebuilt).unwrap();
        let (_, preview) = confirm(&resume.room, &resume.sha256, &keep, b"no\n");
        assert!(preview
            .split_once("Type APPROVE to confirm")
            .unwrap()
            .0
            .contains("compare failure modes"));
        fs::write(&rollout, format!("{history}\n")).unwrap();
        assert!(approval.recheck_launch(&run).is_err());
        fs::write(&rollout, history).unwrap();
        approval.recheck_launch(&run).unwrap();
        approval.spend(&run.id).unwrap();
        let cmd = super::super::command(&config, &run, &rebuilt_prompt).unwrap();
        let args: Vec<_> = cmd.get_args().collect();
        assert!(args
            .windows(2)
            .any(|pair| pair == [OsStr::new("resume"), OsStr::new("fixture-session")]));
        assert_eq!(cmd.get_args().last(), Some(OsStr::new(&prompt)));
    }
}
