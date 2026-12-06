//! `csr-engine companion api setup --console`: take the Console `sessionKey`, list the API
//! organizations by name, pin the one the user picks, check the wallet can be read, and keep the
//! key in the Keychain (service `csr-anthropic-console`).
//!
//! The key goes to `curl` on stdin and to `security -i` on stdin. It is never in argv, a file this
//! step writes, or a line it prints.
use super::api_setup::{SetupArgs, Tools};
use super::console_balance as cb;
use anyhow::{bail, ensure, Context, Result};
use std::io::{BufRead, Write};
use std::path::Path;
use std::process::{Command, Stdio};

/// Put the session key in the Keychain through `security -i` (the command comes on stdin, so the
/// key is not in any argv), then read it back.
pub fn store_cookie(t: &Tools, cookie: &str) -> Result<()> {
    ensure!(
        cb::cookie_shape(cookie),
        "the session key has an unexpected shape"
    );
    let user = std::env::var("USER")
        .ok()
        .filter(|u| {
            !u.is_empty()
                && u.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        })
        .unwrap_or_else(|| "csr".into());
    let mut child = Command::new(&t.security)
        .arg("-i")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("could not start `security`")?;
    if let Some(mut stdin) = child.stdin.take() {
        writeln!(
            stdin,
            "add-generic-password -U -s {} -a {user} -w {cookie}",
            cb::SERVICE
        )?;
    }
    child.wait()?;
    ensure!(
        cb::from_keychain(&t.security).as_deref() == Some(cookie),
        "the Keychain did not keep the session key"
    );
    Ok(())
}

/// Which organization: the `--org` choice (UUID or exact name), the only one, or the user's pick.
fn choose(
    orgs: &[cb::Org],
    wanted: Option<&str>,
    pick: &mut dyn FnMut(&[cb::Org]) -> Option<usize>,
) -> Result<cb::Org> {
    ensure!(
        !orgs.is_empty(),
        "this session has no Console organization with API access"
    );
    if let Some(w) = wanted {
        let hits: Vec<_> = orgs.iter().filter(|o| o.uuid == w || o.name == w).collect();
        ensure!(
            hits.len() == 1,
            "--org must name exactly one of the API organizations listed"
        );
        return Ok(hits[0].clone());
    }
    if let [only] = orgs {
        return Ok(only.clone());
    }
    let at = pick(orgs).filter(|i| *i < orgs.len());
    Ok(orgs[at.context("no organization was chosen")?].clone())
}

/// Everything after the pasted key is in hand. `out` is what the user reads.
pub fn setup(
    pasted: &str,
    wanted: Option<&str>,
    pick: &mut dyn FnMut(&[cb::Org]) -> Option<usize>,
    t: &Tools,
    home: &Path,
    now: f64,
    out: &mut dyn Write,
) -> Result<()> {
    let cookie = cb::extract_cookie(pasted).context(
        "that does not look like a Console sessionKey (letters, digits and - _ = + / . ~)",
    )?;
    let listed = match cb::get(t, &cookie, cb::ORGS_URL) {
        Ok((200, body)) => cb::parse_orgs(&body),
        Ok((401 | 403, _)) => bail!(
            "The Console did not accept the session (it may have expired). Copy a fresh sessionKey and run {} again.",
            cb::SETUP
        ),
        Ok((code, _)) => bail!("The Console answered HTTP {code}: the session could not be checked."),
        Err(_) => bail!("Could not reach platform.claude.com: the session could not be checked."),
    };
    let orgs = listed.context("the Console's organization list was not in the expected form")?;
    let org = choose(&orgs, wanted, pick)?;
    let pin = cb::Pin {
        uuid: org.uuid,
        name: org.name,
    };
    let cache = cb::fetch(t, &cookie, &pin, now, None);
    match cache.state {
        cb::State::Connected => {}
        cb::State::NoBilling => bail!(
            "This Console member cannot see billing (needs the Billing role). {}",
            cb::BILLING_ADVICE
        ),
        cb::State::Expired => bail!(
            "The Console did not accept the session (it may have expired). Copy a fresh sessionKey and run {} again.",
            cb::SETUP
        ),
        cb::State::OrgMissing => bail!("Console org not found"),
        _ => bail!("The Console did not give the wallet; nothing was stored. Try again."),
    }
    store_cookie(t, &cookie)?;
    cb::save_pin(home, &pin)?;
    cb::write_cache(home, &cache)?;
    writeln!(
        out,
        "Stored the Console session key in the Keychain (service {}).",
        cb::SERVICE
    )?;
    writeln!(out, "Pinned the organization \"{}\".", pin.name)?;
    let balance = cache.balance.as_ref().context("no figure")?;
    let promo = balance
        .promo_text()
        .map(|p| format!(" ({p})"))
        .unwrap_or_default();
    writeln!(out, "{}: {}{promo}", cb::LABEL, balance.text())?;
    writeln!(out, "The daemon reads it again at most every 10 minutes.")?;
    Ok(())
}

fn pick_from_stdin(orgs: &[cb::Org]) -> Option<usize> {
    for (i, o) in orgs.iter().enumerate() {
        eprintln!("  {}. {}", i + 1, o.name);
    }
    eprint!("Which organization is your Billing page for? Number: ");
    let _ = std::io::stderr().flush();
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line).ok()?;
    line.trim().parse::<usize>().ok()?.checked_sub(1)
}

pub fn run(args: &SetupArgs) -> Result<()> {
    eprintln!("{}", cb::BILLING_ADVICE);
    let pasted = super::api_setup::read_secret("Paste the Console sessionKey (hidden): ")?;
    let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0., |d| d.as_secs_f64());
    setup(
        &pasted,
        args.org.as_deref(),
        &mut pick_from_stdin,
        &cb::real_tools(),
        &home,
        now,
        &mut std::io::stdout(),
    )
}

#[cfg(test)]
#[path = "console_setup_tests.rs"]
mod tests;
