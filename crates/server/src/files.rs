//! Files people send each other, in the folder `files` next to the server's configuration.
//! Each has a description beside it.

use crate::disk::{self, Disk};
use crate::Shared;
use acre_proto::*;
use anyhow::{bail, Context, Result};
use quinn::{Connection, RecvStream, SendStream};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[derive(Serialize, Deserialize, Clone, Debug)]
struct Held {
    file: File,
    author: u64,
    /// 0 as long as it is not part of one.
    message: u64,
    at: u64,
}

#[derive(Default)]
pub(crate) struct Files {
    /// Without one there are no files.
    folder: Option<PathBuf>,
    /// Bytes for all of them.
    most: u64,
    held: HashMap<u64, Held>,
    /// On their way here: whose, and how large.
    coming: HashMap<u64, (u64, u64)>,
}

/// Files nobody has written a message with yet, for each person.
const LOOSE: usize = MAX_FILES * 2;

fn random() -> u64 {
    let mut bytes = [0; 8];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut bytes).expect("randomness");
    u64::from_ne_bytes(bytes).max(1)
}

impl Files {
    pub fn load(folder: &Path, most: u64) -> Result<Self> {
        std::fs::create_dir_all(folder).with_context(|| format!("creating {}", folder.display()))?;
        let mut files = Self { folder: Some(folder.into()), most, ..Self::default() };
        for entry in std::fs::read_dir(folder).with_context(|| format!("reading {}", folder.display()))? {
            let path = entry?.path();
            // Nothing that is not from here.
            let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or_default();
            let Some(id) = u64::from_str_radix(stem, 16).ok().filter(|_| stem.len() == 16) else { continue };
            if path.extension().is_some_and(|e| e == "new") {
                std::fs::remove_file(&path)?;
                continue;
            }
            let description = path.with_extension("json");
            let held = std::fs::read(&description).ok().and_then(|d| serde_json::from_slice::<Held>(&d).ok());
            let size = std::fs::metadata(path.with_extension("")).map(|m| m.len());
            match held {
                Some(h) if h.file.id == id && h.message > 0 && size.is_ok_and(|s| s == h.file.size) => {
                    files.held.insert(id, h);
                }
                // What was left halfway.
                _ => _ = std::fs::remove_file(&path),
            }
        }
        Ok(files)
    }

    fn path(&self, id: u64) -> Option<PathBuf> {
        Some(self.folder.as_ref()?.join(format!("{id:016x}")))
    }

    pub fn drop_one(&mut self, disk: &Disk, id: u64) {
        if let (Some(_), Some(path)) = (self.held.remove(&id), self.path(id)) {
            disk.remove(path.with_extension("json"));
            disk.remove(path);
        }
    }

    fn drop_where(&mut self, disk: &Disk, which: impl Fn(&Held) -> bool) {
        let ids: Vec<u64> = self.held.values().filter(|h| which(h)).map(|h| h.file.id).collect();
        ids.into_iter().for_each(|id| self.drop_one(disk, id));
    }

    /// With a message, those that belong to it go as well.
    pub fn drop_with(&mut self, disk: &Disk, message: u64) {
        self.drop_where(disk, |h| h.message == message);
    }

    /// Those between two people, of whom only one can have sent it.
    pub fn drop_own(&mut self, disk: &Disk, message: u64, author: u64) {
        self.drop_where(disk, |h| h.message == message && h.author == author);
    }

    /// The previews of links that are not in the message any more.
    pub fn drop_other_links(&mut self, disk: &Disk, message: u64, author: u64, text: &str) {
        let gone = |h: &Held| h.file.link.as_ref().is_some_and(|link| !links(text).any(|l| l == link));
        self.drop_where(disk, |h| h.message == message && h.author == author && gone(h));
    }

    /// What somebody has sent, but not written a message with.
    pub fn drop_loose(&mut self, disk: &Disk, author: u64) {
        self.drop_where(disk, |h| h.message == 0 && h.author == author);
    }

    /// Those that already have their picture.
    pub fn links_in(&self, message: u64, author: u64) -> Vec<String> {
        let these = self.held.values().filter(|h| h.message == message && h.author == author);
        these.filter_map(|h| h.file.link.clone()).collect()
    }

    fn save(&self, disk: &Disk, held: &Held) {
        if let Some(path) = self.path(held.file.id) {
            disk.replace(&path.with_extension("json"), serde_json::to_vec(held).expect("can be written"));
        }
    }

    /// Makes these part of a message, if they are all there and that person's own.
    pub fn attach(&mut self, disk: &Disk, ids: &[u64], author: u64, message: u64) -> Option<Vec<File>> {
        let free = |id: &u64| self.held.get(id).filter(|h| h.author == author && h.message == 0);
        let mut found: Vec<Held> = ids.iter().map(|id| free(id).cloned()).collect::<Option<_>>()?;
        let mut sorted = ids.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        if sorted.len() != ids.len() || ids.len() > MAX_FILES {
            return None;
        }
        for held in &mut found {
            held.message = message;
            self.save(disk, held);
            self.held.insert(held.file.id, held.clone());
        }
        Some(found.into_iter().map(|h| h.file).collect())
    }

    /// Sets room aside for one, for which the oldest have to go. Nobody can push out all
    /// that is from others: beyond a quarter, one's own go first.
    fn reserve(&mut self, disk: &Disk, author: u64, size: u64) -> Result<(u64, PathBuf)> {
        let folder = self.folder.as_ref().context("This server does not keep files.")?;
        let loose = self.held.values().filter(|h| h.author == author && h.message == 0).count();
        let coming = self.coming.values().filter(|c| c.0 == author);
        if loose + coming.clone().count() >= LOOSE {
            bail!("Too many files at once.");
        }
        let share = (self.most / 4).max(size);
        if size > self.most || coming.map(|c| c.1).sum::<u64>() + size > share {
            bail!("The server has no room for that.");
        }
        let id = random();
        let path = folder.join(format!("{id:016x}"));
        loop {
            let sum = |own: bool| {
                let held = self.held.values().filter(|h| !own || h.author == author).map(|h| h.file.size);
                let coming = self.coming.values().filter(|c| !own || c.0 == author).map(|c| c.1);
                held.chain(coming).sum::<u64>() + size
            };
            let own = sum(true) > share;
            if !own && sum(false) <= self.most {
                break;
            }
            let theirs = self.held.values().filter(|h| !own || h.author == author);
            let oldest = theirs.min_by_key(|h| (h.at, h.message)).map(|h| h.file.id);
            self.drop_one(disk, oldest.context("The server has no room for that.")?);
        }
        self.coming.insert(id, (author, size));
        Ok((id, path))
    }
}

/// Room set aside, until the file is there or will not come.
struct Coming<'a> {
    shared: &'a Shared,
    id: u64,
    path: PathBuf,
    /// Then the file stays.
    done: bool,
}

impl Drop for Coming<'_> {
    fn drop(&mut self) {
        self.shared.files.lock().coming.remove(&self.id);
        if !self.done {
            self.shared.disk.remove(self.path.clone());
        }
    }
}

impl<'a> Coming<'a> {
    fn new(shared: &'a Shared, author: u64, size: u64) -> Result<Self> {
        let (id, path) = shared.files.lock().reserve(&shared.disk, author, size)?;
        Ok(Self { shared, id, path, done: false })
    }

    fn finish(mut self, held: Held) -> File {
        let mut files = self.shared.files.lock();
        files.save(&self.shared.disk, &held);
        let file = held.file.clone();
        files.held.insert(file.id, held);
        drop(files);
        self.done = true;
        file
    }
}

/// Puts a picture the server has fetched with the message that links to it.
pub(crate) fn add_preview(shared: &Shared, author: u64, message: u64, link: &str, data: &[u8]) -> Result<File> {
    let (_, width, height) = picture(data).context("not a picture")?;
    let coming = Coming::new(shared, author, data.len() as u64)?;
    disk::replace(&coming.path, data)?;
    let path = link.split(['?', '#']).next().unwrap_or_default();
    let name = tidy_file_name(path);
    let (id, size) = (coming.id, data.len() as u64);
    let file = File { id, name, size, picture: Some((width, height)), link: Some(link.into()) };
    Ok(coming.finish(Held { file, author, message, at: crate::now() }))
}

/// At most this long without a sign of the other side.
const PATIENCE: Duration = Duration::from_secs(30);

/// Sends or receives one file. What goes wrong ends only this.
pub(crate) async fn transfer(
    shared: Arc<Shared>,
    id: u16,
    connection: Connection,
    mut send: SendStream,
    mut receive: RecvStream,
) -> Result<()> {
    // Whatever else there is goes first.
    send.set_priority(-1)?;
    let request = acre_proto::receive::<Transfer>(&mut receive, MAX_REQUEST);
    let request = tokio::time::timeout(PATIENCE, request).await??.context("no request")?;
    let result = match request {
        Transfer::Put { name, size } => put(&shared, id, (&name, size), &mut send, &mut receive).await,
        Transfer::Get { id: file } => get(&shared, file, &connection, &mut send).await,
    };
    if let Err(e) = result {
        send.write_all(&encode(&TransferAnswer::No(e.to_string()))).await?;
    }
    let _ = receive.stop(0u32.into());
    send.finish()?;
    Ok(())
}

async fn put(
    shared: &Shared,
    id: u16,
    (name, size): (&str, u64),
    send: &mut SendStream,
    receive: &mut RecvStream,
) -> Result<()> {
    let me = shared.peers.read().0.get(&id).map(|p| (p.author, shared.rights(p)));
    let (author, rights) = me.context("You are not here any more.")?;
    if size > rights.file_bytes || rights.file_bytes == 0 {
        bail!("Files can have {} MB here.", rights.file_bytes >> 20);
    }
    if size == 0 {
        bail!("The file is empty.");
    }
    let coming = Coming::new(shared, author, size)?;
    send.write_all(&encode(&TransferAnswer::Go { size })).await?;
    let failed = "The server could not save the file.";
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut to = tokio::fs::OpenOptions::from(options).open(&coming.path).await.context(failed)?;
    // Enough to see what it is.
    let (mut start, mut there) = (Vec::new(), 0);
    while there < size {
        let piece = tokio::time::timeout(PATIENCE, receive.read_chunk(64 * 1024, true)).await;
        let piece = piece.context("The file stopped coming.")??.context("The file is incomplete.")?;
        there += piece.bytes.len() as u64;
        if there > size {
            bail!("The file is larger than announced.");
        }
        if start.len() < 512 * 1024 && size <= MAX_PICTURE {
            start.extend_from_slice(&piece.bytes);
        }
        to.write_all(&piece.bytes).await.context(failed)?;
    }
    to.flush().await.context(failed)?;
    drop(to);
    let picture = picture(&start).filter(|_| rights.image_previews).map(|(_, w, h)| (w, h));
    let file = File { id: coming.id, name: tidy_file_name(name), size, picture, link: None };
    let file = coming.finish(Held { file, author, message: 0, at: crate::now() });
    if !shared.peers.read().0.contains_key(&id) {
        shared.files.lock().drop_loose(&shared.disk, author);
    }
    Ok(send.write_all(&encode(&TransferAnswer::Done(file))).await?)
}

async fn get(shared: &Shared, id: u64, connection: &Connection, send: &mut SendStream) -> Result<()> {
    let gone = "The file is not there any more.";
    let (size, path) = {
        let files = shared.files.lock();
        (files.held.get(&id).context(gone)?.file.size, files.path(id).context(gone)?)
    };
    // A new picture goes to everyone. All of them together must not take the whole line.
    let _turn = shared.sending.acquire().await?;
    let mut from = tokio::fs::File::open(path).await.ok().context(gone)?;
    send.write_all(&encode(&TransferAnswer::Go { size })).await?;
    let mut pace = Pace::new(connection);
    let mut piece = vec![0; Pace::PIECE];
    loop {
        let n = from.read(&mut piece).await?;
        if n == 0 {
            return Ok(());
        }
        pace.adjust();
        // Who does not take it must not keep others waiting.
        tokio::time::timeout(PATIENCE, send.write_all(&piece[..n])).await??;
    }
}
