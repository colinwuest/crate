//! What people have written: in the channel one is in, which the server keeps, and to each
//! other, which is kept only here and there.

use acre_proto::*;
use anyhow::Context;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Sender};
use std::thread::JoinHandle;

/// So many messages are kept of each conversation, and so many conversations.
const LINES: usize = 1000;
const PEOPLE: usize = 200;

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Conversation {
    /// Of the other person.
    pub name: String,
    pub lines: VecDeque<Said>,
    #[serde(skip)]
    pub unread: usize,
    /// Whether it is among the tabs.
    pub shown: bool,
    /// Whether the server has older ones.
    #[serde(skip)]
    pub more: bool,
}

/// Those with others are named after their number as an author.
#[derive(Default)]
pub struct Chat {
    pub channel: Conversation,
    pub people: BTreeMap<u64, Conversation>,
    /// Our own number.
    pub me: u64,
    /// How many private messages have come from others.
    pub calls: u64,
    /// Where those with others are kept.
    path: Option<PathBuf>,
    changed: bool,
    /// Counts what happens to messages, so that nobody has to compare them.
    pub news: u64,
    writer: Writer,
}

/// Writes files in the background: sound must not wait for a disk.
#[derive(Default)]
struct Writer(Option<(Sender<Job>, JoinHandle<()>)>);

/// Where to, and what.
type Job = (PathBuf, Vec<u8>);

impl Writer {
    fn write(&mut self, path: PathBuf, text: Vec<u8>) {
        let (jobs, _) = self.0.get_or_insert_with(|| {
            let (jobs, queue) = channel::<Job>();
            let work = move || {
                for (path, text) in queue {
                    if let Err(e) = write(&path, &text) {
                        eprintln!("Messages could not be saved: {e:#}");
                    }
                }
            };
            (jobs, std::thread::spawn(work))
        });
        let _ = jobs.send((path, text));
    }

    /// Waits until all of it is written.
    fn finish(&mut self) {
        if let Some((jobs, thread)) = self.0.take() {
            drop(jobs);
            let _ = thread.join();
        }
    }
}

/// Leaves nothing in it that the window should not show.
fn tidy_message(mut said: Said) -> Said {
    let tidy_author = |a: &mut Author| a.name = tidy_name(&a.name);
    tidy_author(&mut said.author);
    said.deleted.iter_mut().for_each(tidy_author);
    said.role = tidy_name(&said.role);
    said.text = tidy_said(&said.text);
    said.files.truncate(MAX_FILES * 2);
    said.files.iter_mut().for_each(|f| f.name = tidy_file_name(&f.name));
    for r in std::mem::take(&mut said.reactions) {
        r.who.iter().for_each(|a| {
            let mut a = a.clone();
            tidy_author(&mut a);
            react(&mut said.reactions, &a, r.emoji, true);
        });
    }
    said
}

impl Conversation {
    fn add(&mut self, said: Said) {
        match self.lines.binary_search_by_key(&said.number, |s| s.number) {
            // One number for two would confuse the window.
            Ok(i) => self.lines[i] = said,
            Err(0) if self.lines.len() >= LINES => self.more = false,
            Err(i) => self.lines.insert(i, said),
        }
        if self.lines.len() > LINES {
            self.lines.pop_front();
        }
    }

    pub fn find(&mut self, number: u64) -> Option<&mut Said> {
        let i = self.lines.binary_search_by_key(&number, |s| s.number).ok()?;
        self.lines.get_mut(i)
    }
}

impl Chat {
    /// On a server where we have that number. What was written there before is in `path`.
    pub fn begin(&mut self, me: u64, path: Option<PathBuf>) {
        if self.path != path {
            self.save();
            self.writer.finish();
            self.people.clear();
        }
        self.me = me;
        self.leave_channel();
        if let Some(path) = path.filter(|p| self.path.as_ref() != Some(p)) {
            match load(&path) {
                Ok(people) => self.people = people,
                // To be looked at by somebody who knows how.
                Err(_) => _ = std::fs::rename(&path, path.with_extension("broken.json")),
            }
            self.path = Some(path);
        }
    }

    pub fn leave_channel(&mut self) {
        self.news += 1;
        self.channel = Conversation::default();
    }

    /// Does nothing most of the time.
    pub fn save(&mut self) {
        if let Some(path) = self.path.as_ref().filter(|_| std::mem::take(&mut self.changed)) {
            self.writer.write(path.clone(), serde_json::to_vec(&self.people).expect("can be written"));
        }
    }

    /// With that person, or in the channel.
    pub fn with(&mut self, who: Option<u64>) -> Option<&mut Conversation> {
        match who {
            Some(who) => self.people.get_mut(&who),
            None => Some(&mut self.channel),
        }
    }

    pub fn start(&mut self, who: u64, name: &str) {
        if self.people.len() >= PEOPLE && !self.people.contains_key(&who) {
            let last = |c: &Conversation| c.lines.back().map_or(0, |s| s.number);
            let oldest = self.people.iter().filter(|(_, c)| !c.shown).min_by_key(|(_, c)| last(c)).map(|(who, _)| *who);
            let Some(oldest) = oldest else { return };
            self.people.remove(&oldest);
        }
        let talk = self.people.entry(who).or_default();
        (talk.name, talk.shown, self.changed) = (tidy_name(name), true, true);
    }

    /// Takes it off the tabs.
    pub fn close(&mut self, who: u64) {
        if let Some(talk) = self.people.get_mut(&who) {
            (talk.shown, talk.unread, self.changed) = (false, 0, true);
        }
    }

    /// Deletes what is kept of it here.
    pub fn forget(&mut self, who: u64) {
        self.people.remove(&who);
        self.news += 1;
        self.changed = true;
    }

    /// `with`: the other one, if it is a private one.
    pub fn add(&mut self, said: Said, with: Option<(u64, &str)>) {
        let mut said = tidy_message(said);
        let new = said.author.number != self.me && !said.old;
        if let Some((who, name)) = with {
            self.start(who, name);
            // What is private here stays so.
            said.old = false;
        }
        self.news += 1;
        let Some(talk) = self.with(with.map(|w| w.0)) else { return };
        talk.add(said);
        if new {
            talk.unread += 1;
            self.calls += u64::from(with.is_some());
        }
    }

    pub fn react(&mut self, with: Option<u64>, number: u64, author: &Author, emoji: char, on: bool) {
        let author = Author { number: author.number, name: tidy_name(&author.name) };
        if let Some(said) = self.with(with).and_then(|t| t.find(number)).filter(|s| s.deleted.is_none()) {
            react(&mut said.reactions, &author, emoji, on);
            self.news += 1;
            self.changed |= with.is_some();
        }
    }

    /// `own`: whether it was us. In private everyone can only change what is theirs, and
    /// nobody else but the two is there to see to that.
    pub fn change(&mut self, with: Option<u64>, own: bool, number: u64, change: Change) {
        let me = self.me;
        let allowed = |s: &&mut Said| with.is_none() || (s.author.number == me) == own;
        if let Some(said) = self.with(with).and_then(|t| t.find(number)).filter(allowed) {
            said.apply(change);
            *said = tidy_message(said.clone());
            self.news += 1;
            self.changed |= with.is_some();
        }
    }

    pub fn delete_all(&mut self, author: Option<u64>) {
        self.news += 1;
        self.channel.lines.retain(|s| author.is_some_and(|a| s.author.number != a));
    }
}

impl Drop for Chat {
    fn drop(&mut self) {
        self.save();
        self.writer.finish();
    }
}

fn load(path: &Path) -> anyhow::Result<BTreeMap<u64, Conversation>> {
    if !path.exists() {
        return Ok(BTreeMap::new());
    }
    Ok(serde_json::from_slice(&std::fs::read(path)?)?)
}

fn write(path: &Path, text: &[u8]) -> anyhow::Result<()> {
    std::fs::create_dir_all(path.parent().context("no folder")?)?;
    let new = path.with_extension("new");
    std::fs::write(&new, text)?;
    Ok(std::fs::rename(new, path)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(number: u64, author: u64, old: bool) -> Said {
        let who = |name: &str| Author { number: 7, name: name.into() };
        let laughing = Reaction { emoji: '😂', who: vec![who("N7\u{202e}")] };
        let spelling = Reaction { emoji: 'x', who: vec![who("N7")] };
        Said {
            number,
            author: Author { number: author, name: format!("N{author}\u{202e}") },
            role: String::new(),
            to: None,
            at: 5,
            old,
            text: "x\u{202e}".into(),
            files: vec![File { id: 1, name: "../a\u{202e}".into(), size: 1, picture: None, link: None }],
            reactions: vec![laughing, spelling],
            edited: false,
            deleted: None,
        }
    }

    fn chat() -> Chat {
        let mut chat = Chat::default();
        chat.me = 1;
        chat
    }

    #[test]
    fn reactions_and_changes_find_their_message() {
        let mut c = chat();
        let me = Author { number: 1, name: "N1".into() };
        c.add(said(5, 2, false), None);
        c.add(said(6, 2, false), Some((2, "N2")));
        c.add(said(7, 1, false), Some((2, "N2")));
        let line = &c.channel.lines[0];
        assert_eq!((line.author.name.as_str(), line.text.as_str(), line.files[0].name.as_str()), ("N2", "x", "a"));
        c.react(None, 5, &me, '😂', true);
        c.react(None, 6, &me, '👍', true);
        c.react(Some(3), 6, &me, '👍', true);
        let names = |s: &Said| s.reactions.iter().flat_map(|r| &r.who).map(|a| a.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&c.channel.lines[0]), ["N7", "N1"]);
        assert_eq!(names(&c.people[&2].lines[0]), ["N7"]);

        // Between two, each can only change what is theirs.
        let text = |t: &str| Change::Text(t.into());
        c.change(Some(2), true, 6, text("a"));
        c.change(Some(2), false, 7, text("b"));
        assert!(c.people[&2].lines.iter().all(|s| s.text == "x"));
        c.change(Some(2), false, 6, text("a\u{202e}"));
        c.change(Some(2), true, 7, Change::Deleted(me.clone()));
        c.react(Some(2), 7, &me, '👍', true);
        let lines = &c.people[&2].lines;
        assert!(lines[0].text == "a" && lines[0].edited && lines[1].deleted.is_some() && lines[1].reactions.is_empty());

        // The same one again takes the place of the first, and older ones that of older ones.
        c.add(said(5, 2, false), None);
        c.add(said(3, 1, true), None);
        assert_eq!(c.channel.lines.iter().map(|l| l.number).collect::<Vec<_>>(), [3, 5]);
        c.delete_all(Some(2));
        assert_eq!(c.channel.lines.len(), 1);
        c.delete_all(None);
        assert!(c.channel.lines.is_empty());
    }

    #[test]
    fn everything_finds_its_conversation() {
        let mut c = chat();
        c.add(said(1, 2, true), None);
        c.add(said(2, 2, false), None);
        c.add(said(3, 1, false), None);
        assert_eq!((c.channel.lines.len(), c.channel.unread, c.calls), (3, 1, 0));
        c.add(said(4, 2, false), Some((2, "N2")));
        c.add(said(5, 1, false), Some((2, "N2")));
        let bob = c.with(Some(2)).unwrap();
        assert_eq!((bob.lines.len(), bob.unread, bob.shown), (2, 1, true));
        assert_eq!((c.people.len(), c.calls), (1, 1));
    }

    #[test]
    fn a_bad_server_cannot_fill_the_memory() {
        let mut c = chat();
        for n in 2..1500 {
            c.add(said(n, n, false), None);
            c.add(said(n, n, false), Some((n, "x")));
            c.close(n);
        }
        assert_eq!((c.channel.lines.len(), c.people.len()), (LINES, PEOPLE));
        assert!(c.people.contains_key(&1499) && !c.people.contains_key(&2));
        // Nor does it matter how many older ones it has.
        c.channel.more = true;
        c.add(said(1, 5, true), None);
        assert!(c.channel.lines.len() == LINES && !c.channel.more);
    }

    #[test]
    fn private_messages_are_there_again() {
        let folder = std::env::temp_dir().join(format!("crate-messages-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let path = |n: u8| Some(folder.join(format!("messages/{n}.json")));
        let mut c = chat();
        c.begin(1, path(1));
        c.add(said(5, 2, false), Some((2, "Bob")));
        c.add(said(6, 2, false), None);
        // On another server there are others.
        c.begin(8, path(2));
        assert!(c.people.is_empty() && c.channel.lines.is_empty());
        c.begin(1, path(1));
        assert_eq!((c.people[&2].name.as_str(), c.people[&2].lines.len(), c.people[&2].unread), ("Bob", 1, 0));
        c.close(2);
        drop(c);
        let mut c = chat();
        c.begin(1, path(1));
        assert!(!c.people[&2].shown && c.people[&2].lines.len() == 1);
        c.forget(2);
        c.save();
        c.writer.finish();
        assert!(!std::fs::read_to_string(path(1).unwrap()).unwrap().contains("Bob"));
        // Something else in its place is set aside.
        std::fs::write(path(3).unwrap(), "what").unwrap();
        c.begin(1, path(3));
        assert!(folder.join("messages/3.broken.json").exists());
        // Where nothing can be saved, everything else goes on.
        std::fs::remove_dir_all(&folder).unwrap();
        std::fs::write(&folder, "").unwrap();
        c.start(2, "Bob");
        drop(c);
        std::fs::remove_file(&folder).unwrap();
    }
}
