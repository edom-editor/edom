//! How edom reaches a daemon on another machine: the ssh command line (TERM-0035).
//!
//! The editor runs `/usr/bin/ssh` itself, through its process choke point, with these
//! arguments and no shell: the host is checked to be a host and not an option, and the
//! remote command is the owner's setting (default `edom-ptyd`) with `--mux` after it.
//! ssh runs in batch mode, so it never asks for a password or a passphrase or to accept a
//! host key: with no terminal of its own there is nobody to ask, and a listing that runs
//! in the background must not wait on a prompt (TERM-0040). The owner's own ssh
//! configuration (keys, agent, `ControlMaster`, `ProxyJump`) applies as it does to any
//! `ssh` they run.

/// The ssh edom runs: the system's, never one found on `PATH`.
pub const SSH: &str = "/usr/bin/ssh";
/// What runs on the other machine unless set: `edom-ptyd` on the remote user's `PATH`.
pub const REMOTE_COMMAND: &str = "edom-ptyd";

/// Whether `host` names a host (or `user@host`) and cannot be taken for an option or
/// split by a shell: letters, digits and `.-_@:%[]`, not starting with `-`.
pub fn valid_host(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 255
        && !host.starts_with('-')
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || ".-_@:%[]".contains(c))
}

/// The arguments of `ssh` that reach the daemon on `host` through `remote_command
/// --mux`. The remote command is one string, as ssh sends it to the remote user's shell.
pub fn ssh_args(host: &str, remote_command: &str) -> Vec<String> {
    let mut args: Vec<String> = [
        // No terminal on the other side: the stream is the protocol's.
        "-T",
        // No escape character either.
        "-e",
        "none",
        // Never a prompt; fail instead (TERM-0040).
        "-o",
        "BatchMode=yes",
        "-o",
        "ConnectTimeout=10",
        // A connection that went quiet because the network did is noticed in 45 s.
        "-o",
        "ServerAliveInterval=15",
        "-o",
        "ServerAliveCountMax=3",
        "--",
    ]
    .map(str::to_owned)
    .to_vec();
    args.push(host.to_owned());
    args.push(format!("{remote_command} --mux"));
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: platform/terminals#R96
    #[test]
    fn hosts_are_not_options_or_shell_words() {
        for good in [
            "devbox",
            "me@devbox.example.org",
            "10.0.0.2",
            "[::1]",
            "a_b-c",
        ] {
            assert!(valid_host(good), "{good}");
        }
        for bad in [
            "",
            "-oProxyCommand=touch /tmp/x",
            "a b",
            "a;b",
            "$(id)",
            "a\nb",
            "`x`",
        ] {
            assert!(!valid_host(bad), "{bad:?}");
        }
    }

    // spec: platform/terminals#R97
    #[test]
    fn the_host_comes_after_the_options_and_their_end() {
        let args = ssh_args("devbox", "~/bin/edom-ptyd");
        let at = args.iter().position(|a| a == "--").unwrap();
        assert_eq!(args[at + 1], "devbox");
        assert_eq!(args[at + 2], "~/bin/edom-ptyd --mux");
        assert_eq!(args.len(), at + 3);
        assert!(args.windows(2).any(|w| w == ["-o", "BatchMode=yes"]));
    }
}
