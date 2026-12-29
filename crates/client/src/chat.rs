//! What people have written: in the channel one is in, and to each other.

use acre_proto::{tidy_name, tidy_said, Said};
use std::collections::{BTreeMap, VecDeque};

/// So many messages are kept of each conversation, and so many conversations.
const LINES: usize = 100;
const PEOPLE: usize = 50;

#[derive(serde::Serialize, Clone, PartialEq, Debug)]
pub struct Line {
    /// Counts up, to tell them apart.
    pub number: u64,
    pub name: String,
    pub mine: bool,
    /// Seconds since 1970.
    pub at: u64,
    pub text: String,
}

#[derive(Default)]
pub struct Conversation {
    pub lines: VecDeque<Line>,
    pub unread: usize,
}

/// Only for as long as the program runs; nothing of it is written to disk.
#[derive(Default)]
pub struct Chat {
    pub channel: Conversation,
    /// By name, as somebody who comes back has another id.
    pub people: BTreeMap<String, Conversation>,
    /// How many private messages have come from others.
    pub calls: u64,
    count: u64,
}

impl Chat {
    /// With the person of that name, or in the channel.
    pub fn with(&mut self, name: Option<&str>) -> Option<&mut Conversation> {
        match name {
            Some(name) => self.people.get_mut(name),
            None => Some(&mut self.channel),
        }
    }

    pub fn start(&mut self, name: &str) {
        if self.people.len() < PEOPLE {
            self.people.entry(name.to_owned()).or_default();
        }
    }

    /// `whom`: the name of the one it is for, if it is a private one.
    pub fn add(&mut self, said: Said, me: u16, whom: Option<&str>) {
        let (name, text) = (tidy_name(&said.name), tidy_said(&said.text));
        // Old ones may be from somebody who had that id before.
        let mine = said.from == me && !said.old;
        let private = said.to.is_some();
        let other = private.then(|| if mine { whom.unwrap_or_default().to_owned() } else { name.clone() });
        if let Some(other) = &other {
            self.start(other);
        }
        self.count += 1;
        let number = self.count;
        let Some(talk) = self.with(other.as_deref()) else { return };
        if talk.lines.len() == LINES {
            talk.lines.pop_front();
        }
        talk.lines.push_back(Line { number, name, mine, at: said.at, text });
        if !mine && !said.old {
            talk.unread += 1;
            self.calls += u64::from(private);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(from: u16, to: Option<u16>, old: bool) -> Said {
        Said { from, name: format!("N{from}"), to, at: 5, old, text: "x\u{202e}".into() }
    }

    #[test]
    fn everything_finds_its_conversation() {
        let mut c = Chat::default();
        c.add(said(2, None, true), 1, None);
        c.add(said(2, None, false), 1, None);
        c.add(said(1, None, false), 1, None);
        assert_eq!((c.channel.lines.len(), c.channel.unread, c.calls), (3, 1, 0));
        assert_eq!(c.channel.lines.iter().map(|l| l.mine).collect::<Vec<_>>(), [false, false, true]);
        assert_eq!(c.channel.lines[0].text, "x");
        c.add(said(2, Some(1), false), 1, Some("N1"));
        c.add(said(1, Some(2), false), 1, Some("N2"));
        let bob = c.with(Some("N2")).unwrap();
        assert_eq!((bob.lines.len(), bob.unread), (2, 1));
        assert_eq!((c.people.len(), c.calls), (1, 1));
    }

    #[test]
    fn a_bad_server_cannot_fill_the_memory() {
        let mut c = Chat::default();
        for from in 2..1000 {
            c.add(said(from, None, false), 1, None);
            c.add(said(from, Some(1), false), 1, None);
        }
        assert_eq!((c.channel.lines.len(), c.people.len()), (LINES, PEOPLE));
    }
}
