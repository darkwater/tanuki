//! The `ws://host[:port]/path` URLs `connect_embassy` takes.

use alloc::string::{String, ToString};

/// Where to connect: a `ws://` URL taken apart.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Target {
    pub(crate) host: String,
    pub(crate) port: u16,
    /// Starts with `/`.
    pub(crate) path: String,
}

impl Target {
    /// `None` for anything but `ws://host[:port][/path]` (no `wss://`, user
    /// info, IPv6 literals or fragments).
    pub(crate) fn parse(url: &str) -> Option<Self> {
        let rest = url.strip_prefix("ws://")?;
        let (authority, path) = match rest.find('/') {
            Some(slash) => rest.split_at(slash),
            None => (rest, "/"),
        };
        if path.contains('#') || authority.contains(['@', '[', ']', '?']) {
            return None;
        }
        let (host, port) = match authority.split_once(':') {
            Some((host, port)) => (host, port.parse().ok().filter(|&port| port != 0)?),
            None => (authority, 80),
        };
        if host.is_empty() {
            return None;
        }
        Some(Self {
            host: host.to_string(),
            port,
            path: path.to_string(),
        })
    }

    /// The `Host` header: the port is left out when it is the default.
    pub(crate) fn host_header(&self) -> String {
        if self.port == 80 {
            self.host.clone()
        } else {
            alloc::format!("{}:{}", self.host, self.port)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Target;

    fn target(host: &str, port: u16, path: &str) -> Option<Target> {
        Some(Target {
            host: host.into(),
            port,
            path: path.into(),
        })
    }

    #[test]
    fn parses_host_port_and_path() {
        assert_eq!(
            Target::parse("ws://tanuki.fbk.red/ws"),
            target("tanuki.fbk.red", 80, "/ws")
        );
        assert_eq!(
            Target::parse("ws://192.168.0.2:5167/ws?x=1"),
            target("192.168.0.2", 5167, "/ws?x=1")
        );
        assert_eq!(Target::parse("ws://host"), target("host", 80, "/"));
        assert_eq!(Target::parse("ws://host:81"), target("host", 81, "/"));
    }

    #[test]
    fn rejects_what_it_doesnt_support() {
        for url in [
            "wss://tanuki.fbk.red/ws",
            "http://host/ws",
            "ws://",
            "ws://:80/ws",
            "ws://host:0/ws",
            "ws://host:99999/ws",
            "ws://host:x/ws",
            "ws://user@host/ws",
            "ws://[::1]/ws",
            "ws://host/ws#frag",
        ] {
            assert_eq!(Target::parse(url), None, "{url}");
        }
    }

    #[test]
    fn host_header_leaves_out_the_default_port() {
        assert_eq!(Target::parse("ws://h/ws").unwrap().host_header(), "h");
        assert_eq!(
            Target::parse("ws://h:5167/ws").unwrap().host_header(),
            "h:5167"
        );
    }
}
