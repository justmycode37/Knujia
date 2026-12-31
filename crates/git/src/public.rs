//! What a hub for others may talk to: only what everybody can reach anyway. Whoever names an address there
//! doesn't have the computer it is used on, and must not get at its files or at the network it is in.

use crate::without_password;
use knujia_core::reply::short;
use knujia_core::{Error, Result, err};
use std::net::{IpAddr, ToSocketAddrs};

/// The name of the computer in an address that everybody can use. Git and curl each have their own idea of what
/// an address means, so only what nobody can misread is one.
pub fn host(address: &str) -> Result<&str> {
    let host = address.strip_prefix("https://").and_then(|rest| rest.split_once('/')).and_then(|(place, _)| {
        let (who, host) = place.rsplit_once('@').unwrap_or(("", place));
        let is_plain = who.bytes().all(|c| c.is_ascii_alphanumeric() || b"-._~%+:".contains(&c)) && host.bytes().all(|c| c.is_ascii_alphanumeric() || b"-.".contains(&c));
        (is_plain && host.contains('.') && !host.starts_with(['.', '-'])).then_some(host)
    });
    host.filter(|_| !address.contains(char::is_control)).ok_or_else(|| refused(address))
}

fn refused(address: &str) -> Error {
    err!("bad_address", "This hub can't reach \"{}\".", short(&without_password(address), 200)).next("Give it an address that everybody can reach, as https://example.org/ann/site.git, with nothing but the name between // and /.")
}

/// Git's settings for this address. The name stands for the computers we have looked at, and doesn't lead to another
/// one a moment later. Nor does what answers there. It may think for minutes before it says something, as over a large
/// project, but not for ever.
pub fn settings(address: &str) -> Result<Vec<String>> {
    let host = host(address)?;
    let found = (host, 443).to_socket_addrs().map_err(|e| err!("git_failed", "Git could not find {host}: {e}"))?;
    let found: Vec<IpAddr> = found.map(|at| at.ip()).collect();
    if found.is_empty() || !found.iter().all(|ip| is_public(*ip)) {
        return Err(refused(address));
    }
    let found: Vec<String> = found.iter().map(|ip| if ip.is_ipv6() { format!("[{ip}]") } else { ip.to_string() }).collect();
    Ok(vec!["protocol.allow=never".into(), "protocol.https.allow=always".into(), "http.followRedirects=false".into(), "http.lowSpeedLimit=1000".into(), "http.lowSpeedTime=300".into(), format!("http.curloptResolve={host}:443:{}", found.join(","))])
}

fn is_public(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            let is_special = ip.is_private() || ip.is_loopback() || ip.is_link_local() || ip.is_documentation() || a == 0 || a >= 224;
            // Behind a provider, for protocols, for relays, and for measuring.
            !is_special && !matches!((a, b, c), (100, 64..=127, _) | (192, 0, 0) | (192, 88, 99) | (198, 18..=19, _))
        }
        // All that is given out today, without what only wraps another address and what is for documents.
        IpAddr::V6(ip) => {
            let [a, b, ..] = ip.segments();
            a & 0xe000 == 0x2000 && a != 0x2002 && !(a == 0x2001 && (b < 0x200 || b == 0xdb8)) && a != 0x3fff
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_everybody_can_reach_is_an_address_for_a_hub_for_others() {
        for bad in [
            "", "/Users/ann/p.git", "../p.git", "file:///p.git", "ssh://git@example.org/x", "git@example.org:ann/x", "http://example.org/x", "ext::sh -c x", "--upload-pack=x", "https://example.org",
            "https://localhost/x", "https://example.org:22/x", "https://[::1]/x", "https://example.org\\@127.0.0.1/x", "https://evil.org?@example.org/x", "https://evil.org#@example.org/x", "https://a@b@example.org/x",
            "https://example.org/x\n", "HTTPS://example.org/x", "https:///x", "https://.example.org/x",
        ] {
            assert!(host(bad).unwrap_err().is("bad_address"), "{bad}");
        }
        assert_eq!(host("https://ann:geheim@example.org/ann/x.git").unwrap(), "example.org");
        // A number needs no network to be looked up. Some systems know these shorter ways to write one.
        for bad in ["127.0.0.1", "10.1.2.3", "192.168.0.1", "172.16.0.1", "169.254.169.254", "100.64.0.1", "0.0.0.0", "255.255.255.255", "224.0.0.1", "198.18.0.1", "127.1", "0x7f.1"] {
            assert!(settings(&format!("https://{bad}/x")).is_err(), "{bad}");
        }
        assert!(settings("https://ann:geheim@8.8.8.8/x").unwrap().contains(&"http.curloptResolve=8.8.8.8:443:8.8.8.8".to_string()));
        for (ip, is_one) in [("::1", false), ("::ffff:10.0.0.1", false), ("fe80::1", false), ("fd00::1", false), ("64:ff9b::a00:1", false), ("2002:a00:1::", false), ("2001:db8::1", false), ("2606:4700::1111", true)] {
            assert_eq!(is_public(ip.parse().unwrap()), is_one, "{ip}");
        }
    }
}
