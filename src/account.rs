//! Which account the `claude` command would use, and so who pays for what it's
//! asked. A Claude plan includes that use. A key, a Console account or a cloud
//! provider is billed for every request, and nobody should find that out later.

use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::{
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Mutex,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Debug, PartialEq)]
pub enum Account {
    /// Signed in with a plan that includes this, by the name people know it by.
    Plan(String),
    /// Something else, which may be billed for each request.
    Billed(String),
    SignedOut,
    /// It didn't say, so it may be billed too.
    Unknown,
}

/// Plans with their own limits, where nothing more is charged unless someone turned that
/// on. Enterprise isn't one: those can be billed for what's used.
const PLANS: [(&str, &str); 5] = [("free", "Free"), ("pro", "Pro"), ("max", "Max"), ("ultra", "Ultra"), ("team", "Team")];

/// The `claude` command, set up so that it can only use the account it's signed in with.
/// A key someone has for other things it would take over a plan without a word.
pub fn claude(path: &Path) -> Command {
    let mut command = Command::new(path);
    for (name, _) in std::env::vars_os() {
        let name = name.to_string_lossy();
        if name.starts_with("ANTHROPIC_") || name.starts_with("CLAUDE_CODE_USE_") {
            command.env_remove(&*name);
        }
    }
    command
}

/// What `claude auth status` said, and when.
static SEEN: Mutex<Option<(Account, Instant)>> = Mutex::new(None);

/// What it said last, without asking again.
pub fn seen() -> Option<Account> {
    SEEN.lock().unwrap().as_ref().map(|s| s.0.clone())
}

/// Have the next one who wants to know ask again.
pub fn forget() {
    *SEEN.lock().unwrap() = None;
}

/// Whether to ask again before showing it. Someone may be signing in right now.
pub fn is_stale() -> bool {
    !SEEN.lock().unwrap().as_ref().is_some_and(|(account, at)| matches!(account, Account::Plan(_)) || at.elapsed() < Duration::from_secs(4))
}

/// Ask it now. Takes less than a tenth of a second.
pub fn look(path: &Path) -> Account {
    let account = ask(path).map_or(Account::Unknown, |status| read(&status));
    *SEEN.lock().unwrap() = Some((account.clone(), Instant::now()));
    account
}

fn ask(path: &Path) -> Result<Value> {
    let mut child = claude(path)
        .args(["auth", "status", "--json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("starting Claude Code")?;
    let mut out = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = out.read_to_string(&mut text);
        text
    });
    let until = Instant::now() + Duration::from_secs(5);
    // Signed out, it says so and ends with an error.
    while child.try_wait()?.is_none() {
        if Instant::now() > until {
            let _ = child.kill();
            let _ = child.wait();
            bail!("Claude Code didn't say who is signed in");
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    Ok(serde_json::from_str(&reader.join().unwrap_or_default())?)
}

fn read(status: &Value) -> Account {
    let field = |name: &str| status[name].as_str().unwrap_or("");
    let plan = PLANS.iter().find(|p| p.0 == field("subscriptionType"));
    match (status["loggedIn"].as_bool(), field("authMethod"), field("apiProvider"), plan) {
        (Some(false), ..) => Account::SignedOut,
        (Some(true), "claude.ai", "firstParty", Some((_, name))) => Account::Plan(name.to_string()),
        (Some(true), "claude.ai", "firstParty", None) => Account::Billed("your organization's Claude account".into()),
        (Some(true), _, "firstParty", _) => Account::Billed("the Claude Console account or key it's signed in with".into()),
        (Some(true), _, other, _) if !other.is_empty() => Account::Billed(format!("your {other} account")),
        _ => Account::Unknown,
    }
}

/// Until when a plan's limit is used up and more would cost extra, in seconds since 1970.
static USED_UP: Mutex<u64> = Mutex::new(0);

/// Whether an event from Claude Code says that this isn't covered by a plan after all.
pub fn is_extra(event: &Value) -> Option<String> {
    let limits = &event["rate_limit_info"];
    if limits["isUsingOverage"] == true {
        let until = limits["resetsAt"].as_u64().unwrap_or_else(|| now() + 3600);
        *USED_UP.lock().unwrap() = until;
        return Some(used_up().unwrap_or_else(|| LIMIT.into()));
    }
    let source = event["apiKeySource"].as_str().filter(|s| event["subtype"] == "init" && *s != "none")?;
    Some(format!("Claude Code wanted to use {source} instead of your Claude plan, which may be billed for each request, so handsfree stopped. To pay for each request, choose “Claude API” on the Model page"))
}

const LIMIT: &str = "your Claude plan's limit is used up, and going on would use paid credits, so handsfree stopped. Wait until the limit resets, or choose another provider on the Model page";

/// Why not to ask yet, if a plan's limit was used up a moment ago.
pub fn used_up() -> Option<String> {
    (now() < *USED_UP.lock().unwrap()).then(|| LIMIT.into())
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Where the `claude` command is.
pub fn command() -> Option<PathBuf> {
    let home = crate::omarchy::config::home();
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .chain([home.join(".local/bin"), home.join(".claude/local")])
        .map(|d| d.join("claude"))
        .find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_a_plan_counts_as_one() {
        let status = |logged_in: bool, method: &str, provider: &str, plan: Value| read(&json!({"loggedIn": logged_in, "authMethod": method, "apiProvider": provider, "subscriptionType": plan}));
        assert_eq!(status(true, "claude.ai", "firstParty", json!("max")), Account::Plan("Max".into()));
        assert_eq!(status(false, "none", "firstParty", json!(null)), Account::SignedOut);
        for (method, provider, plan) in [("api_key", "firstParty", json!(null)), ("api_key", "firstParty", json!("pro")), ("console", "firstParty", json!(null)), ("third_party", "bedrock", json!(null)), ("claude.ai", "vertex", json!("pro")), ("claude.ai", "firstParty", json!("enterprise")), ("claude.ai", "firstParty", json!(null))] {
            assert!(matches!(status(true, method, provider, plan.clone()), Account::Billed(_)), "{method} {provider} {plan}");
        }
        for odd in [json!({}), json!([]), json!({"loggedIn": "yes"}), json!({"loggedIn": true})] {
            assert_eq!(read(&odd), Account::Unknown, "{odd}");
        }
    }

    #[test]
    fn what_a_plan_does_not_cover_is_noticed() {
        assert!(is_extra(&json!({"type": "system", "subtype": "init", "apiKeySource": "none"})).is_none());
        assert!(is_extra(&json!({"type": "system", "subtype": "init"})).is_none());
        assert!(is_extra(&json!({"type": "rate_limit_event", "rate_limit_info": {"isUsingOverage": false, "resetsAt": 1}})).is_none());
        assert!(is_extra(&json!({"type": "system", "subtype": "init", "apiKeySource": "ANTHROPIC_API_KEY"})).unwrap().contains("ANTHROPIC_API_KEY"));
    }
}
