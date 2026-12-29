//! Tells commands that only show something from ones that may change something.
//!
//! It knows a list of commands and which of their options are safe, and takes
//! everything else for a change: a wrong "no" costs a question, a wrong "yes"
//! could cost a file.

use regex::Regex;
use std::sync::LazyLock;

/// Showing these would put them on screen, and so in front of the model.
static SECRET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\.ssh|\.gnupg|\.pki|\.aws|\.kube|\.docker/config|\.env\b|\.netrc|\.pgpass|\.pem\b|\.key\b|\.kdbx?\b|id_(?:rsa|ed25519|ecdsa)|shadow|keyring|password|passwd|secret|credential|token|cookies|login data|wallet|/environ\b|_history\b").unwrap()
});

/// Whether running this line changes nothing and shows nothing secret.
pub fn is_read_only(line: &str) -> bool {
    let line = line.trim();
    !line.is_empty() && !SECRET.is_match(line) && split(line).is_some_and(|commands| commands.iter().all(|c| harmless(c)))
}

/// The commands on a line, as words. `None` for anything that needs a real
/// shell to understand: substitutions, redirections, history, jobs, groups.
fn split(line: &str) -> Option<Vec<Vec<String>>> {
    let (mut commands, mut words, mut word, mut any) = (vec![], vec![], String::new(), false);
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\'' => loop {
                match chars.next()? {
                    '\'' => break any = true,
                    c if c.is_control() || c == '!' => return None,
                    c => word.push(c),
                }
            },
            '"' => loop {
                match chars.next()? {
                    '"' => break any = true,
                    c if c.is_control() || matches!(c, '$' | '`' | '\\' | '!') => return None,
                    c => word.push(c),
                }
            },
            ' ' | ';' | '|' | '&' => {
                if any || !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                    any = false;
                }
                if c == ' ' {
                    continue;
                }
                let twice = chars.next_if_eq(&c).is_some();
                // One & leaves something running, and ;; isn't for command lines.
                if words.is_empty() || (c == '&') != twice && c != '|' {
                    return None;
                }
                commands.push(std::mem::take(&mut words));
            }
            // Throwing messages away writes nothing.
            '>' if word == "2" => {
                word.clear();
                let rest: String = chars.clone().take_while(|c| !matches!(c, ' ' | ';' | '|')).collect();
                if rest != "/dev/null" && rest != "&1" {
                    return None;
                }
                chars.nth(rest.chars().count() - 1);
            }
            c if c.is_control() || matches!(c, '$' | '`' | '\\' | '!' | '<' | '>' | '(' | ')' | '{' | '}' | '#') => return None,
            c => word.push(c),
        }
    }
    if any || !word.is_empty() {
        words.push(word);
    }
    // "ls;" is fine, "ls &&" is unfinished.
    if !words.is_empty() {
        commands.push(words);
    } else if !line.ends_with(';') {
        return None;
    }
    Some(commands)
}

fn harmless(command: &[String]) -> bool {
    let words: Vec<&str> = command.iter().map(String::as_str).collect();
    let Some((name, args)) = words.split_first() else { return false };
    let options = || args.iter().copied().filter(|a| a.starts_with('-') || a.starts_with('+'));
    let plain = || args.iter().copied().filter(|a| !a.starts_with('-') && !a.starts_with('+'));
    // Every option is one of these, or an amount like -20 or +10M.
    let amount = |o: &str| o.len() > 1 && o[1..].trim_end_matches(['c', 'k', 'M', 'G', 'h', 'd']).chars().all(|c| c.is_ascii_digit());
    let only = |known: &[&str]| options().all(|o| known.contains(&o.split('=').next().unwrap_or(o)) || amount(o));
    // Every option is short ones from this set, like -lah.
    let letters = |known: &str| options().all(|o| o.starts_with('-') && !o.starts_with("--") && o[1..].chars().all(|c| known.contains(c) || c.is_ascii_digit()));
    let without = |bad: &[&str]| options().all(|o| !bad.iter().any(|b| o.starts_with(b)));
    match *name {
        // Nothing these take can write or run anything.
        "ls" | "ll" | "la" | "lsa" | "lt" | "lta" | "eza" | "lsd" | "pwd" | "cd" | ".." | "..." | "cat" | "head" | "tail" | "wc" | "grep" | "egrep" | "fgrep" | "stat" | "du" | "df" | "free" | "uptime" | "cal"
        | "whoami" | "id" | "groups" | "uname" | "which" | "whereis" | "type" | "true" | "clear" | "ps" | "pgrep" | "lsblk" | "lscpu" | "lspci" | "lsusb" | "lsmod" | "nproc" | "sensors"
        | "cut" | "tr" | "nl" | "tac" | "rev" | "diff" | "cmp" | "comm" | "basename" | "dirname" | "realpath" | "readlink" | "md5sum" | "sha256sum" | "jq" | "fastfetch" | "who" | "w"
        | "last" => true,
        "top" | "htop" | "btop" | "hostname" => args.is_empty(),
        "history" => args.iter().all(|a| a.chars().all(|c| c.is_ascii_digit())),
        "bat" => letters("npA") || only(&["--plain", "--language"]),
        "less" | "more" => letters("NSRiFX"),
        "man" => options().next().is_none(),
        "rg" => without(&["--pre", "--hostname-bin", "--search-zip", "-z"]),
        "fd" => letters("HIaleti") || only(&["--hidden", "--type", "--extension"]),
        "tree" => letters("aLdfhspugDCI"),
        "file" => letters("biLz"),
        // Its second name is a file to write.
        "uniq" => letters("cdui") && plain().count() <= 1,
        "sort" => letters("nrhufkVt"),
        // Anything else would set it.
        "date" => args.iter().all(|a| a.starts_with('+') || ["-u", "-R", "-I", "--utc", "--iso-8601"].contains(a)),
        "lsof" => letters("inPtup"),
        "ss" => letters("tulnpaexs4"),
        "ip" => args.iter().all(|a| ["a", "addr", "address", "r", "route", "l", "link", "n", "neigh", "show", "-br", "-brief", "-c", "-4", "-6"].contains(a)),
        "find" => only(&["-name", "-iname", "-type", "-size", "-mtime", "-mmin", "-maxdepth", "-mindepth", "-path", "-ipath", "-not", "-empty", "-newer", "-print", "-ls", "-o", "-a", "-user"]),
        "git" => git(args),
        "pacman" | "yay" => {
            args.first().is_some_and(|a| {
                let how = a.trim_start_matches('-');
                a.starts_with('-') && !a.starts_with("--") && (how.starts_with('Q') || how.starts_with('S') && how.len() > 1 && how[1..].chars().all(|c| matches!(c, 's' | 'i' | 'l')))
            }) && options().count() == 1
        }
        "systemctl" => {
            let mut verbs = plain();
            verbs.next().is_some_and(|v| ["status", "is-active", "is-enabled", "is-failed", "list-units", "list-unit-files", "list-timers", "cat", "show"].contains(&v))
                && only(&["--user", "--no-pager", "--all", "--failed", "-l", "-n", "--type", "--state"])
        }
        "journalctl" => only(&["-u", "-f", "-n", "-b", "-e", "-x", "-xe", "-xeu", "-k", "-r", "-p", "--user", "--since", "--until", "--no-pager", "--unit", "--user-unit"]),
        "docker" => match args.first() {
            Some(&("ps" | "images" | "logs" | "stats" | "version" | "info")) => true,
            Some(&"compose") => matches!(args.get(1), Some(&("ps" | "logs" | "ls"))),
            _ => false,
        },
        "node" | "python" | "python3" | "cargo" | "rustc" | "npm" | "go" | "java" | "ruby" | "gcc" => matches!(args, ["--version" | "-v" | "-V" | "version"]) && !(*name == "python" && args == ["-v"]),
        _ => false,
    }
}

fn git(args: &[&str]) -> bool {
    let Some((verb, rest)) = args.split_first() else { return true };
    let safe = |a: &&str| !["--output", "--ext-diff", "--textconv", "--open-files", "-O"].iter().any(|bad| a.starts_with(bad));
    match *verb {
        "status" | "log" | "diff" | "show" | "blame" | "shortlog" | "rev-parse" | "ls-files" | "describe" => rest.iter().all(safe),
        "branch" => rest.iter().all(|a| ["-a", "-r", "-v", "-vv", "--list", "--all", "--show-current"].contains(a)),
        "remote" | "tag" => rest.iter().all(|a| ["-v", "-l", "--list"].contains(a)),
        "stash" => matches!(rest, ["list" | "show", ..]) && rest.iter().all(safe),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looking_needs_no_permission() {
        for line in [
            "ls",
            "ls -la ~/Projects",
            "ls *.rs",
            "cd ~/Projects && ls",
            "pwd; ls",
            "git status",
            "git log --oneline -5",
            "git diff HEAD~1 -- src",
            "git branch -a",
            "cat README.md | grep -i 'web app' | head -20",
            "ps aux | grep firefox",
            "df -h",
            "du -sh * | sort -rh | head",
            "find . -name '*.rs' -type f",
            "find . -size +10M",
            "find ~/.config -maxdepth 1 2>/dev/null",
            "journalctl --user -u handsfree -n 50 2>&1 | tail",
            "systemctl --user status pipewire",
            "pacman -Qi firefox",
            "yay -Ss brave",
            "docker ps -a",
            "date +%H:%M",
            "python --version",
            "tail -f log.txt",
        ] {
            assert!(is_read_only(line), "{line}");
        }
    }

    #[test]
    fn anything_that_could_change_something_asks() {
        for line in [
            "",
            "rm x",
            "mkdir pancake",
            "touch x",
            "sudo ls",
            "npm test",
            "./ls",
            "/tmp/ls",
            "ls > files.txt",
            "ls >> files.txt",
            "ls 2> errors.txt",
            "ls 2>/dev/nullx",
            "cat < x",
            "ls; rm x",
            "ls && rm x",
            "ls || rm x",
            "ls | xargs rm",
            "ls | tee x",
            "ls & rm x",
            "ls &",
            "ls &&",
            "ls |& rm",
            "ls 2>&1; rm x",
            "ls\nrm x",
            "ls\trm",
            "ls $(rm x)",
            "ls `rm x`",
            "ls \"$(rm x)\"",
            "cat <(rm x)",
            "ls $X",
            "ls !!",
            "ls \"!rm\"",
            "ls \\; rm",
            "ls 'unfinished",
            "X=1 ls",
            "find . -delete",
            "find . -exec rm {} +",
            "find . -name x -fprint y",
            "sort -o x y",
            "sort --output=x y",
            "sort --compress-program=x y",
            "uniq a b",
            "tree -o x",
            "rg --pre=./x y",
            "less +!rm x",
            "less -o x y",
            "man --pager=x ls",
            "bat --pager x y",
            "date -s 2020-01-01",
            "date 01010000",
            "hostname new",
            "git push",
            "git diff --output=x",
            "git -c core.pager=x log",
            "git branch -D main",
            "git branch new",
            "git tag v1",
            "git stash",
            "git remote add x y",
            "pacman -S x",
            "pacman -Sy",
            "pacman -Ssy",
            "pacman -Rns x",
            "pacman -Q --root /x -R",
            "systemctl restart x",
            "systemctl --user status x --root=/y",
            "journalctl --vacuum-size=1",
            "journalctl --rotate",
            "docker rm x",
            "docker compose up",
            "ip link set eth0 down",
            "history -c",
            "sed -i s/a/b/ x",
            "awk '{system(1)}' x",
            "python x.py",
            "node -e 1",
            "echo hello",
            "env",
        ] {
            assert!(!is_read_only(line), "{line}");
        }
    }

    #[test]
    fn secrets_are_not_shown_unasked() {
        for line in ["cat ~/.ssh/id_ed25519", "cat .env", "grep -r password .", "head /etc/shadow", "cat ~/.bash_history", "cat /proc/1/environ"] {
            assert!(!is_read_only(line), "{line}");
        }
    }
}
