//! Fetches pictures that people have links to. The server does so once for all: if everyone
//! did it, whoever owns the page would learn who is here.

use acre_proto::{links, MAX_PICTURE};
use anyhow::{ensure, Context, Result};
use std::io::Read;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;
use ureq::http::Uri;
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};

/// Of each message.
const MOST: usize = 4;

/// Links in a text that look like pictures. Others are left alone: opening one can mean
/// something, such as confirming an address.
pub(crate) fn pictures(text: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for link in links(text).filter(|l| looks_like_a_picture(l)) {
        if found.len() < MOST && !found.iter().any(|f| f == link) {
            found.push(link.into());
        }
    }
    found
}

fn looks_like_a_picture(link: &str) -> bool {
    const KINDS: [&str; 5] = ["png", "jpg", "jpeg", "gif", "webp"];
    let link = link.split('#').next().unwrap_or_default().to_ascii_lowercase();
    let (path, query) = link.split_once('?').unwrap_or((&link, ""));
    let named = path.rsplit_once('.').is_some_and(|(_, e)| KINDS.contains(&e));
    named || query.split('&').any(|p| p.split_once('=').is_some_and(|(k, v)| k == "format" && KINDS.contains(&v)))
}

/// Only what is out on the internet: not the server's own computer, nor others next to it
/// that trust it.
fn is_public(address: IpAddr) -> bool {
    match address.to_canonical() {
        IpAddr::V4(a) => {
            let [x, y, z, _] = a.octets();
            let special = matches!(
                (x, y, z),
                (0 | 10 | 127, ..) | (100, 64..=127, _) | (169, 254, _) | (172, 16..=31, _) | (192, 168, _)
            ) || matches!(
                (x, y, z),
                (192, 0, 0 | 2) | (192, 88, 99) | (198, 18 | 19, _) | (198, 51, 100) | (203, 0, 113)
            ) || x >= 224;
            !special
        }
        // What is given out to the public, without what stands for addresses of the other kind.
        IpAddr::V6(a) => match a.segments() {
            [0x2001, y, ..] => y >= 0x200 && y != 0xdb8,
            [0x2002, ..] | [0x3fff, 0..=0xfff, ..] => false,
            [x, ..] => (0x2000..0x4000).contains(&x),
        },
    }
}

/// Looks at every address there is a connection to, also after being sent elsewhere.
#[derive(Debug)]
struct Careful {
    names: DefaultResolver,
    /// For tests.
    anywhere: bool,
}

impl Resolver for Careful {
    fn resolve(
        &self,
        uri: &Uri,
        config: &ureq::config::Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let found = self.names.resolve(uri, config, timeout)?;
        let mut good = self.names.empty();
        let fine = |a: &&SocketAddr| self.anywhere || is_public(a.ip()) && matches!(a.port(), 80 | 443);
        found.iter().filter(fine).for_each(|a| good.push(*a));
        if good.is_empty() {
            return Err(ureq::Error::HostNotFound);
        }
        Ok(good)
    }
}

/// Takes its time; not for where others wait.
pub(crate) fn fetch(link: &str, anywhere: bool) -> Result<Vec<u8>> {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(15)))
        .max_redirects(4)
        // It would connect in our place, wherever it likes.
        .proxy(None)
        .user_agent(format!("CRATE/{} (link preview)", env!("CARGO_PKG_VERSION")))
        .build();
    let names = Careful { names: DefaultResolver::default(), anywhere };
    let agent = ureq::Agent::with_parts(config, DefaultConnector::default(), names);
    let mut answer = agent.get(link).call()?;
    let mut data = Vec::new();
    let mut body = answer.body_mut().as_reader();
    // No need to load the rest of something else.
    body.by_ref().take(16).read_to_end(&mut data)?;
    let kinds: [&[u8]; 4] = [b"\x89PNG", b"GIF8", b"RIFF", b"\xff\xd8\xff"];
    ensure!(kinds.iter().any(|k| data.starts_with(k)), "not a picture");
    body.take(MAX_PICTURE).read_to_end(&mut data)?;
    ensure!(data.len() as u64 <= MAX_PICTURE, "too large");
    acre_proto::picture(&data).context("not a picture")?;
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_pictures_are_fetched() {
        let found = pictures(
            "https://a.example/b.PNG https://a.example/b.PNG https://a.example/confirm?x=1 https://b.example/c.jpg?w=5 \
             https://pbs.example/media/x?format=jpg&name=large https://a.example/d.webp#top https://png",
        );
        let expected = [
            "https://a.example/b.PNG",
            "https://b.example/c.jpg?w=5",
            "https://pbs.example/media/x?format=jpg&name=large",
            "https://a.example/d.webp#top",
        ];
        assert_eq!(found, expected);
        assert_eq!(pictures(&(0..9).map(|i| format!("http://a.example/{i}.gif ")).collect::<String>()).len(), MOST);
    }

    #[test]
    fn addresses_nearby_are_off_limits() {
        for near in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "169.254.169.254",
            "0.0.0.0",
            "100.64.0.1",
            "192.0.0.1",
            "198.18.0.1",
            "224.0.0.1",
            "255.255.255.255",
            "240.0.0.1",
            "::1",
            "::",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "::127.0.0.1",
            "fe80::1",
            "fc00::1",
            "fd12::1",
            "ff02::1",
            "64:ff9b::7f00:1",
            "2002:7f00:1::",
            "2001:db8::1",
            "2001::1",
            "3fff::1",
        ] {
            assert!(!is_public(near.parse().unwrap()), "{near}");
        }
        for far in
            ["1.1.1.1", "172.32.0.1", "100.128.0.1", "192.0.1.1", "2606:4700::1111", "2a00:1450::1", "2001:4860::8888"]
        {
            assert!(is_public(far.parse().unwrap()), "{far}");
        }
    }

    #[test]
    fn a_link_cannot_lead_into_the_house() {
        let site = acre_dummy::site([("/a.png".to_owned(), b"\x89PNG secret".to_vec())].into());
        let port = site.rsplit(':').next().unwrap();
        for link in [
            format!("{site}/a.png"),
            format!("http://localhost:{port}/a.png"),
            format!("http://[::ffff:127.0.0.1]:{port}/a.png"),
            format!("http://2130706433:{port}/a.png"),
            "http://127.0.0.1/a.png".into(),
            "file:///C:/a.png".into(),
        ] {
            let error = format!("{:#}", fetch(&link, false).unwrap_err());
            assert!(!error.contains("not a picture"), "{link}: {error}");
        }
        // Reached, if it may.
        assert!(fetch(&format!("{site}/a.png"), true).unwrap_err().to_string().contains("not a picture"));
        assert!(fetch(&format!("{site}/b.png"), true).unwrap_err().to_string().contains("404"));
    }

    #[test]
    fn pictures_can_only_be_so_large() {
        let mut large = b"GIF89a\x02\x01\x03\0".to_vec();
        let small = large.clone();
        large.resize(MAX_PICTURE as usize + 1, 0);
        let site = acre_dummy::site([("/l.gif".to_owned(), large), ("/s.gif".to_owned(), small.clone())].into());
        assert!(fetch(&format!("{site}/l.gif"), true).is_err());
        assert_eq!(fetch(&format!("{site}/s.gif"), true).unwrap(), small);
    }
}
