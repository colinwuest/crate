//! What people write to each other. That in channels is kept in the folder `chat` next to
//! the server's configuration; that between two people only passes through.

use crate::disk::Disk;
use crate::{files, now, preview, Config, Peer, Shared};
use acre_proto::*;
use anyhow::{Context, Result};
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;

/// Sent at a time.
const PAGE: usize = 50;

#[derive(Default)]
struct Talk {
    said: VecDeque<Said>,
    /// One line for each message; the last with a number counts.
    path: Option<PathBuf>,
    lines: usize,
    /// There is something in the file that should not be there any more.
    stale: bool,
}

pub(crate) struct Talks {
    /// By channel.
    talks: Vec<Talk>,
    /// For each of them.
    most: usize,
}

fn line(said: &Said) -> Vec<u8> {
    let mut line = serde_json::to_vec(said).expect("can be written");
    line.push(b'\n');
    line
}

impl Talk {
    fn read(path: &Path) -> Result<(BTreeMap<u64, Said>, usize)> {
        let text = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        let (mut all, mut lines, mut broken) = (BTreeMap::new(), 0, 0);
        for line in text.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
            lines += 1;
            match serde_json::from_slice::<Said>(line) {
                Ok(said) => _ = all.insert(said.number, said),
                Err(_) => broken += 1,
            }
        }
        if broken > 0 {
            // Such as the last one, if the power went out.
            let copy = path.with_extension("bad");
            println!("{broken} of {lines} lines in {} make no sense; there is a copy in .bad", path.display());
            std::fs::copy(path, copy)?;
            lines = usize::MAX;
        }
        Ok((all, lines))
    }

    fn find(&mut self, number: u64) -> Option<&mut Said> {
        let place = self.said.binary_search_by_key(&number, |s| s.number).ok()?;
        Some(&mut self.said[place])
    }

    /// Writes down how a message is now.
    fn note(&mut self, disk: &Disk, number: u64) {
        let Some(line) = self.find(number).map(|s| line(s)) else { return };
        if let Some(path) = &self.path {
            disk.append(path, line);
            self.lines += 1;
        }
    }
}

impl Talks {
    /// Only in memory.
    pub fn new(config: &Config) -> Self {
        let talks = config.channels.iter().map(|_| Talk::default()).collect();
        Self { talks, most: config.chat_history.max(PAGE) }
    }

    pub fn load(config: &Config, folder: &Path) -> Result<Self> {
        let mut talks = Self::new(config);
        if config.chat_history == 0 || !config.chat {
            return Ok(talks);
        }
        std::fs::create_dir_all(folder).with_context(|| format!("creating {}", folder.display()))?;
        for (i, talk) in talks.talks.iter_mut().enumerate() {
            // Names can have anything in them, and there can be the same more than once.
            let name = &config.channels[i].name;
            let same = config.channels[..i].iter().filter(|c| c.name == *name).count();
            let digest = crate::people::digest(&format!("{same} {name}"));
            let plain: String = name.chars().filter(char::is_ascii_alphanumeric).take(30).collect();
            let path = folder.join(format!("{plain}-{}.jsonl", &digest[..12]));
            if path.exists() {
                let (said, lines) = Talk::read(&path)?;
                let skip = said.len().saturating_sub(talks.most);
                talk.said = said.into_values().skip(skip).collect();
                (talk.lines, talk.stale) = (lines, lines > talk.said.len());
            }
            talk.path = Some(path);
        }
        Ok(talks)
    }

    fn all(&self) -> impl Iterator<Item = &Said> {
        self.talks.iter().flat_map(|t| &t.said)
    }

    /// The highest numbers of a message and of an author.
    pub fn last(&self) -> (u64, u64) {
        let reactions = |s: &Said| s.reactions.iter().flat_map(|r| &r.who).map(|a| a.number).max().unwrap_or(0);
        let authors = self.all().map(|s| s.author.number.max(reactions(s)));
        (self.all().map(|s| s.number).max().unwrap_or(0), authors.max().unwrap_or(0))
    }

    /// Writes files anew that have something in them which was changed or deleted.
    pub fn tidy_up(&mut self, disk: &Disk) {
        let most = self.most;
        for talk in &mut self.talks {
            let Some(path) = talk.path.as_ref().filter(|_| talk.stale || talk.lines > 2 * most + 100) else { continue };
            disk.replace(path, talk.said.iter().flat_map(line).collect());
            (talk.lines, talk.stale) = (talk.said.len(), false);
        }
    }
}

/// Whom something is for: one person, or a channel.
#[derive(Clone, Copy)]
enum To {
    One(u16),
    Channel(u16),
}

impl Shared {
    fn write_to(peers: &BTreeMap<u16, Peer>, from: u16, to: To, message: &ToClient) {
        let message = encode(message);
        let there = |p: &&Peer| match to {
            To::One(id) => p.modern && (p.user.id == id || p.user.id == from),
            To::Channel(channel) => p.modern && p.user.channel == channel,
        };
        peers.values().filter(there).for_each(|p| Self::tell(p, &message));
    }

    /// Where something already is that somebody wants to change.
    fn place(peers: &BTreeMap<u16, Peer>, me: &Peer, to: Option<u16>) -> Option<To> {
        let Some(to) = to else { return Some(To::Channel(me.user.channel)) };
        peers.get(&to).filter(|p| p.modern && to != me.user.id).map(|_| To::One(to))
    }

    /// What was written in a channel, from before that number.
    fn send_page(&self, peer: &Peer, before: u64) {
        let talks = self.talks.lock();
        let talk = &talks.talks[peer.user.channel as usize].said;
        let end = talk.partition_point(|s| s.number < before);
        let start = end.saturating_sub(PAGE);
        talk.range(start..end).for_each(|s| Self::tell(peer, &encode(&ToClient::Said(s.clone()))));
        Self::tell(peer, &encode(&ToClient::Earlier(start > 0)));
    }

    pub(crate) fn catch_up(&self, peer: &Peer) {
        if peer.modern && self.config.chat {
            self.send_page(peer, u64::MAX);
        }
    }

    pub(crate) fn earlier(&self, me: &mut Peer, before: u64) {
        if me.modern && self.config.chat && me.reacting.take(1.0) {
            self.send_page(me, before);
        }
    }

    pub(crate) fn pass_on(
        self: &Arc<Self>,
        peers: &mut BTreeMap<u16, Peer>,
        id: u16,
        to: Option<u16>,
        (text, files): (&str, &[u64]),
    ) {
        let text = tidy_said(text);
        let Some(me) = peers.get_mut(&id).filter(|p| p.modern && self.config.chat) else { return };
        if text.is_empty() && files.is_empty() {
            return;
        }
        let notice = |text: &str| encode(&ToClient::Notice(text.into()));
        if !me.writing.take(1.0) {
            return Self::tell(me, &notice("Not sent: too many messages at once."));
        }
        let me = &peers[&id];
        let there = to.map(|to| peers.get(&to).filter(|_| to != id));
        let problem = match there {
            Some(None) => Some("Not sent: they have left."),
            Some(Some(p)) if !p.modern => Some("Not sent: their CRATE is too old for messages."),
            _ => None,
        };
        if let Some(problem) = problem {
            return Self::tell(me, &notice(problem));
        }
        let number = self.number.fetch_add(1, Ordering::Relaxed) + 1;
        let Some(files) = self.files.lock().attach(&self.disk, files, me.author, number) else {
            return Self::tell(me, &notice("Not sent: the files are not on the server any more."));
        };
        let mut said = Said {
            number,
            author: me.as_author(),
            role: self.roles[me.role as usize].0.name.clone(),
            to,
            at: now(),
            old: false,
            text,
            files,
            reactions: Vec::new(),
            edited: false,
            deleted: None,
        };
        self.remember(me, None);
        let place = to.map_or(To::Channel(me.user.channel), To::One);
        Self::write_to(peers, id, place, &ToClient::Said(said.clone()));
        self.look_at_links(me, place, number, &said.text);
        if let To::Channel(channel) = place {
            said.old = true;
            let mut talks = self.talks.lock();
            let most = talks.most;
            let talk = &mut talks.talks[channel as usize];
            talk.said.push_back(said);
            talk.note(&self.disk, number);
            while talk.said.len() > most {
                let first = talk.said.pop_front().expect("there are some");
                self.files.lock().drop_with(&self.disk, first.number);
            }
        }
    }

    /// Those between two people are not kept, so only they know whether the message exists.
    pub(crate) fn react(
        &self,
        peers: &mut BTreeMap<u16, Peer>,
        id: u16,
        (to, number, emoji, on): (Option<u16>, u64, char, bool),
    ) {
        let allowed = |p: &&mut Peer| p.modern && self.config.chat && self.rights(p).reactions && is_emoji(emoji);
        let Some(me) = peers.get_mut(&id).filter(allowed) else { return };
        if !me.reacting.take(1.0) {
            return Self::tell(me, &encode(&ToClient::Notice("Too many reactions at once.".into())));
        }
        let (me, author) = (&peers[&id], peers[&id].as_author());
        let Some(place) = Self::place(peers, me, to) else { return };
        if let To::Channel(channel) = place {
            let talk = &mut self.talks.lock().talks[channel as usize];
            let Some(said) = talk.find(number).filter(|s| s.deleted.is_none()) else { return };
            if !react(&mut said.reactions, &author, emoji, on) {
                return;
            }
            talk.note(&self.disk, number);
        }
        self.remember(me, None);
        Self::write_to(peers, id, place, &ToClient::Reacted { from: id, author, to, number, emoji, on });
    }

    /// Edits a message or deletes it.
    pub(crate) fn change(
        self: &Arc<Self>,
        peers: &mut BTreeMap<u16, Peer>,
        id: u16,
        to: Option<u16>,
        number: u64,
        text: Option<String>,
    ) {
        let Some(me) = peers.get_mut(&id).filter(|p| p.modern && self.config.chat) else { return };
        if !me.changing.take(1.0) {
            return Self::tell(me, &encode(&ToClient::Notice("Not changed: too much at once.".into())));
        }
        let (me, author) = (&peers[&id], peers[&id].as_author());
        let text = text.map(|t| tidy_said(&t));
        let change = text.clone().map_or(Change::Deleted(author.clone()), Change::Text);
        let Some(place) = Self::place(peers, me, to) else { return };
        if let To::Channel(channel) = place {
            let talk = &mut self.talks.lock().talks[channel as usize];
            let Some(said) = talk.find(number).filter(|s| s.deleted.is_none()) else { return };
            let own = said.author.number == author.number;
            let allowed = own || text.is_none() && self.rights(me).delete_messages;
            // Nothing is not a message.
            let empty = text.as_ref().is_some_and(|t| t.is_empty() && said.files.iter().all(|f| f.link.is_some()));
            if !allowed || empty || text.as_ref() == Some(&said.text) {
                return;
            }
            said.apply(change.clone());
            if text.is_none() && !own {
                println!("{:?} deleted a message by {:?}", author.name, said.author.name);
            }
            talk.stale = true;
            talk.note(&self.disk, number);
            if text.is_none() {
                self.files.lock().drop_with(&self.disk, number);
            }
        } else if text.is_none() {
            self.files.lock().drop_own(&self.disk, number, author.number);
        }
        Self::write_to(peers, id, place, &ToClient::Changed { from: id, to, number, change });
        if let Some(text) = text {
            self.files.lock().drop_other_links(&self.disk, number, author.number, &text);
            self.look_at_links(me, place, number, &text);
        }
    }

    pub(crate) fn delete_all(&self, peers: &BTreeMap<u16, Peer>, me: &Peer, author: Option<u64>) {
        if !me.modern || !self.rights(me).delete_messages {
            return;
        }
        let channel = me.user.channel;
        let whose = |s: &Said| author.is_none_or(|a| s.author.number == a);
        let talk = &mut self.talks.lock().talks[channel as usize];
        let mut files = self.files.lock();
        talk.said.iter().filter(|s| whose(s)).for_each(|s| files.drop_with(&self.disk, s.number));
        let before = talk.said.len();
        talk.said.retain(|s| !whose(s));
        talk.stale = true;
        let (name, by) = (&self.config.channels[channel as usize].name, me.as_author());
        println!("{:?} deleted {} messages in {name:?}", by.name, before - talk.said.len());
        Self::write_to(peers, me.user.id, To::Channel(channel), &ToClient::DeletedAll { author, by });
    }

    /// Gets the pictures a message has links to, if there are any new ones.
    fn look_at_links(self: &Arc<Self>, me: &Peer, place: To, number: u64, text: &str) {
        let links = preview::pictures(text);
        if links.is_empty() || !self.rights(me).image_previews {
            return;
        }
        let there = self.files.lock().links_in(number, me.author);
        let (shared, id, author) = (self.clone(), me.user.id, me.author);
        tokio::spawn(async move {
            for link in links.into_iter().filter(|l| !there.contains(l)) {
                let Ok(turn) = shared.fetching.clone().acquire_owned().await else { return };
                let (work, address) = (shared.clone(), link.clone());
                let fetched = tokio::task::spawn_blocking(move || {
                    let _turn = turn;
                    let data = preview::fetch(&address, work.nearby_links.load(Ordering::Relaxed))?;
                    files::add_preview(&work, author, number, &address, &data)
                });
                if let Ok(Ok(file)) = fetched.await {
                    shared.show_preview((id, author), place, number, file);
                }
            }
        });
    }

    fn show_preview(&self, (id, author): (u16, u64), place: To, number: u64, file: File) {
        let peers = &self.peers.read().0;
        let (picture, link) = (file.id, file.link.clone().unwrap_or_default());
        let change = Change::Preview(file);
        let fits = match place {
            To::Channel(channel) => {
                let talk = &mut self.talks.lock().talks[channel as usize];
                let fits = |s: &&mut Said| s.deleted.is_none() && links(&s.text).any(|l| l == link);
                let said = talk.find(number).filter(fits);
                let fits = said.map(|s| s.apply(change.clone())).is_some();
                talk.note(&self.disk, number);
                fits
            }
            To::One(_) => peers.get(&id).is_some_and(|p| p.author == author),
        };
        if !fits {
            // Deleted or changed in the meantime.
            return self.files.lock().drop_one(&self.disk, picture);
        }
        let to = if let To::One(to) = place { Some(to) } else { None };
        Self::write_to(peers, id, place, &ToClient::Changed { from: id, to, number, change });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(number: u64, text: &str) -> Said {
        Said {
            number,
            author: Author { number: 7, name: "Ann".into() },
            role: String::new(),
            to: None,
            at: 1,
            old: true,
            text: text.into(),
            files: Vec::new(),
            reactions: Vec::new(),
            edited: false,
            deleted: None,
        }
    }

    #[test]
    fn a_damaged_file_does_not_stop_the_server() {
        let folder = std::env::temp_dir().join(format!("crate-chat-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let (config, disk) = (Config::default(), Disk::default());
        let mut talks = Talks::load(&config, &folder).unwrap();
        talks.talks[0].said.extend([said(1, "a"), said(2, "b")]);
        [1, 2].into_iter().for_each(|n| talks.talks[0].note(&disk, n));
        disk.flush();
        let path = talks.talks[0].path.clone().unwrap();
        let whole = std::fs::read(&path).unwrap();
        std::fs::write(&path, &whole[..whole.len() - 9]).unwrap();
        let mut talks = Talks::load(&config, &folder).unwrap();
        assert_eq!(talks.talks[0].said, [said(1, "a")]);
        assert_eq!(talks.last(), (1, 7));
        // And goes on as if nothing had been.
        talks.tidy_up(&disk);
        talks.talks[0].said.push_back(said(3, "c"));
        talks.talks[0].note(&disk, 3);
        disk.flush();
        assert!(path.with_extension("bad").exists());
        assert_eq!(Talks::load(&config, &folder).unwrap().talks[0].said, [said(1, "a"), said(3, "c")]);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn files_do_not_grow_without_end() {
        let folder = std::env::temp_dir().join(format!("crate-chat2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let same = crate::ChannelConfig { name: "Lobby".into(), ..Default::default() };
        let config = Config { chat_history: 60, channels: vec![same.clone(), same], ..Config::default() };
        let disk = Disk::default();
        let mut talks = Talks::load(&config, &folder).unwrap();
        assert_ne!(talks.talks[0].path, talks.talks[1].path);
        talks.talks[0].said.push_back(said(1, "a"));
        (0..300).for_each(|_| talks.talks[0].note(&disk, 1));
        talks.tidy_up(&disk);
        disk.flush();
        assert_eq!(std::fs::read(talks.talks[0].path.as_ref().unwrap()).unwrap(), line(&said(1, "a")));
        std::fs::remove_dir_all(folder).unwrap();
    }
}
