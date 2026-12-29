//! Sends files to the server and gets them from there, each on a stream of its own.

use crate::state::Shared;
use acre_proto::*;
use anyhow::{anyhow, bail, ensure, Context, Result};
use bytes::Bytes;
use quinn::{Connection, RecvStream};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::task::AbortHandle;

/// What is to be sent.
pub enum Source {
    Path(PathBuf),
    /// Such as a picture from the clipboard.
    Data(String, Vec<u8>),
}

/// Goes with the next message to `to`.
pub struct Upload {
    pub key: u32,
    pub to: Option<u64>,
    pub name: String,
    pub size: u64,
    pub sent: u64,
    /// Once it is there.
    pub file: Option<File>,
    pub error: Option<String>,
    task: Option<AbortHandle>,
}

impl Drop for Upload {
    fn drop(&mut self) {
        self.task.iter().for_each(AbortHandle::abort);
    }
}

/// On its way to this PC, or there already.
#[derive(Default)]
pub struct Download {
    pub got: u64,
    pub size: u64,
    pub path: Option<PathBuf>,
    pub error: Option<String>,
}

#[derive(Default)]
pub struct Transfers {
    pub uploads: Vec<Upload>,
    pub downloads: HashMap<u64, Download>,
    /// Counts what happens to downloads.
    pub news: u64,
    last: u32,
    /// Pictures shown lately.
    pictures: VecDeque<(u64, &'static str, Bytes)>,
}

/// What pictures may take in memory.
const PICTURES: usize = 64 << 20;

impl Transfers {
    /// To change something about it.
    fn download(&mut self, id: u64) -> &mut Download {
        self.news += 1;
        self.downloads.entry(id).or_default()
    }

    fn upload(&mut self, key: u32) -> Option<&mut Upload> {
        self.uploads.iter_mut().find(|u| u.key == key)
    }

    /// Those that can go with a message, which they then do.
    pub fn take(&mut self, to: Option<u64>) -> Vec<u64> {
        let ready = self.uploads.iter().filter(|u| u.to == to).filter_map(|u| u.file.as_ref().map(|f| f.id));
        let ready = ready.collect();
        self.uploads.retain(|u| u.to != to || u.file.is_none());
        ready
    }

    fn keep_picture(&mut self, id: u64, kind: &'static str, data: Bytes) {
        self.pictures.push_back((id, kind, data));
        while self.pictures.iter().map(|p| p.2.len()).sum::<usize>() > PICTURES {
            self.pictures.pop_front();
        }
    }
}

/// Only now and then: everything goes through one lock.
struct Progress(Instant);

impl Progress {
    fn due(&mut self) -> bool {
        let due = self.0.elapsed() > Duration::from_millis(100);
        if due {
            self.0 = Instant::now();
        }
        due
    }
}

/// Begins to send a file that will go with the next message to `to`.
pub fn attach(state: &Shared, to: Option<u64>, source: Source) {
    let looked = match &source {
        Source::Path(path) => {
            let name = path.file_name().map_or(String::new(), |n| n.to_string_lossy().into_owned());
            let about = std::fs::metadata(path);
            let folder = about.as_ref().is_ok_and(|m| m.is_dir());
            let size = if folder { Err("is a folder") } else { about.map(|m| m.len()).map_err(|_| "cannot be read") };
            (name, size)
        }
        Source::Data(name, data) => (name.clone(), Ok(data.len() as u64)),
    };
    let name = tidy_file_name(&looked.0);
    let mut s = state.lock();
    let Some(o) = s.online() else { return };
    let (most, connection, runtime) = (o.rights().file_bytes, o.connection(), o.runtime());
    let there = s.transfers.uploads.iter().filter(|u| u.to == to).count();
    let problem = match looked.1 {
        _ if most == 0 => Some("You cannot send files on this server.".into()),
        Err(why) => Some(format!("\"{name}\" {why}.")),
        Ok(0) => Some(format!("\"{name}\" is empty.")),
        Ok(size) if size > most => {
            Some(format!("\"{name}\" is larger than the {} MB you can send on this server.", most >> 20))
        }
        Ok(_) if there >= MAX_FILES => Some(format!("One message can have up to {MAX_FILES} files.")),
        Ok(_) => None,
    };
    if let Some(problem) = problem {
        return s.warn(problem);
    }
    let size = looked.1.unwrap_or(0);
    s.transfers.last += 1;
    let key = s.transfers.last;
    let work = {
        let (state, name) = (state.clone(), name.clone());
        async move {
            let result = upload(&state, key, &connection, source, &name, size).await;
            if let Some(u) = state.lock().transfers.upload(key) {
                match result {
                    Ok(file) => (u.sent, u.file) = (size, Some(file)),
                    Err(e) => u.error = Some(format!("{e:#}")),
                }
            }
        }
    };
    let task = Some(runtime.spawn(work).abort_handle());
    s.transfers.uploads.push(Upload { key, to, name, size, sent: 0, file: None, error: None, task });
}

async fn answer(receive: &mut RecvStream) -> Result<TransferAnswer> {
    match acre_proto::receive(receive, MAX_REQUEST).await?.context("The server did not answer.")? {
        TransferAnswer::No(why) => bail!(tidy(&why, 200)),
        answer => Ok(answer),
    }
}

async fn upload(
    state: &Shared,
    key: u32,
    connection: &Connection,
    source: Source,
    name: &str,
    size: u64,
) -> Result<File> {
    let mut from: Box<dyn tokio::io::AsyncRead + Send + Unpin> = match source {
        Source::Path(path) => Box::new(tokio::fs::File::open(path).await.context("The file cannot be opened.")?),
        Source::Data(_, data) => Box::new(std::io::Cursor::new(data)),
    };
    let (mut send, mut receive) = connection.open_bi().await?;
    // Whatever else there is goes first.
    send.set_priority(-1)?;
    send.write_all(&encode(&Transfer::Put { name: name.into(), size })).await?;
    ensure!(matches!(answer(&mut receive).await?, TransferAnswer::Go { .. }), "The server does not take files.");
    let mut pace = Pace::new(connection);
    let (mut piece, mut sent) = (vec![0; Pace::PIECE], 0);
    let mut progress = Progress(Instant::now());
    while sent < size {
        let n = from.read(&mut piece).await.context("The file cannot be read.")?;
        // It may have become shorter or longer meanwhile. The server notices the first.
        let n = n.min((size - sent) as usize);
        pace.adjust();
        // It may not want any more of it, and says why.
        if n == 0 || send.write_all(&piece[..n]).await.is_err() {
            break;
        }
        sent += n as u64;
        if progress.due() {
            state.lock().transfers.upload(key).context("not wanted any more")?.sent = sent;
        }
    }
    let _ = send.finish();
    match answer(&mut receive).await? {
        TransferAnswer::Done(file) => Ok(File { name: tidy_file_name(&file.name), ..file }),
        _ => bail!("The server does not take files."),
    }
}

/// Gets a file, piece by piece. The first is empty and tells how large it is.
async fn get(connection: &Connection, id: u64) -> Result<(RecvStream, u64)> {
    let (mut send, mut receive) = connection.open_bi().await?;
    send.write_all(&encode(&Transfer::Get { id })).await?;
    let _ = send.finish();
    match answer(&mut receive).await? {
        TransferAnswer::Go { size } => Ok((receive, size)),
        _ => bail!("The server does not give files."),
    }
}

/// Puts a file into this folder, under a name that is still free there.
pub fn save(state: &Shared, file: File, folder: PathBuf) {
    let mut s = state.lock();
    let Some((connection, runtime)) = s.online().map(|o| (o.connection(), o.runtime())) else { return };
    let before = s.transfers.downloads.get(&file.id);
    if before.is_some_and(|d| d.error.is_none() && d.path.as_ref().is_none_or(|p| p.exists())) {
        return;
    }
    *s.transfers.download(file.id) = Download { size: file.size, ..Download::default() };
    drop(s);
    let state = state.clone();
    runtime.spawn(async move {
        let result = download(&state, &connection, &file, &folder).await;
        let mut s = state.lock();
        let d = s.transfers.download(file.id);
        match result {
            Ok(path) => d.path = Some(path),
            Err(e) => d.error = Some(format!("{e:#}")),
        }
    });
}

/// Keeps a name free by putting an empty file there, and removes it if nothing comes of it.
struct Reserved {
    path: PathBuf,
    part: PathBuf,
    done: bool,
}

impl Reserved {
    fn new(folder: &Path, name: &str) -> Result<Self> {
        let (stem, ending) = name.rfind('.').filter(|i| *i > 0).map_or((name, ""), |i| name.split_at(i));
        for n in 1..1000 {
            let name = if n == 1 { name.to_owned() } else { format!("{stem} ({n}){ending}") };
            let (path, part) = (folder.join(&name), folder.join(format!("{name}.part")));
            if part.exists() {
                continue;
            }
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(_) => return Ok(Self { path, part, done: false }),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(anyhow!(e).context(format!("The file cannot be saved in {}", folder.display()))),
            }
        }
        bail!("There are too many files with this name.")
    }
}

impl Drop for Reserved {
    fn drop(&mut self) {
        if !self.done {
            let _ = std::fs::remove_file(&self.part);
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

async fn download(state: &Shared, connection: &Connection, file: &File, folder: &Path) -> Result<PathBuf> {
    let failed = "The file cannot be saved.";
    let (mut receive, size) = get(connection, file.id).await?;
    let mut reserved = Reserved::new(folder, &file.name)?;
    let mut to = tokio::fs::File::create(&reserved.part).await.context(failed)?;
    let mut progress = Progress(Instant::now());
    let mut got = 0;
    while let Some(piece) = receive.read_chunk(64 * 1024, true).await? {
        got += piece.bytes.len() as u64;
        ensure!(got <= size && size <= file.size, "The file is not what it was.");
        to.write_all(&piece.bytes).await.context(failed)?;
        if progress.due() {
            state.lock().transfers.download(file.id).got = got;
        }
    }
    ensure!(got == size, "The file is incomplete.");
    to.flush().await.context(failed)?;
    drop(to);
    // Windows then asks before it starts it, as with everything from the internet.
    let mut mark = reserved.part.clone().into_os_string();
    mark.push(":Zone.Identifier");
    let _ = tokio::fs::write(mark, "[ZoneTransfer]\r\nZoneId=3\r\n").await;
    std::fs::rename(&reserved.part, &reserved.path).context(failed)?;
    reserved.done = true;
    Ok(reserved.path.clone())
}

pub type Picture = Option<(&'static str, Bytes)>;

/// Gives a picture to `show`, once it is there, or nothing if there is none.
pub fn picture(state: &Shared, id: u64, show: impl FnOnce(Picture) + Send + 'static) {
    let s = state.lock();
    if let Some((_, kind, data)) = s.transfers.pictures.iter().find(|p| p.0 == id) {
        let found = Some((*kind, data.clone()));
        drop(s);
        return show(found);
    }
    let Some((connection, runtime)) = s.online().map(|o| (o.connection(), o.runtime())) else {
        drop(s);
        return show(None);
    };
    drop(s);
    let state = state.clone();
    runtime.spawn(async move {
        let get = async {
            let (mut receive, size) = get(&connection, id).await?;
            ensure!(size <= MAX_PICTURE, "too large");
            let data = receive.read_to_end(size as usize).await?;
            let kind = acre_proto::picture(&data).context("not a picture")?.0;
            anyhow::Ok((kind, Bytes::from(data)))
        };
        let found = get.await.ok();
        if let Some((kind, data)) = &found {
            state.lock().transfers.keep_picture(id, kind, data.clone());
        }
        show(found);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_free_name_is_found() {
        let folder = std::env::temp_dir().join(format!("crate-names-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let names: Vec<_> = (0..3)
            .map(|_| {
                let mut r = Reserved::new(&folder, "a.tar").unwrap();
                r.done = true;
                r.path.file_name().unwrap().to_str().unwrap().to_owned()
            })
            .collect();
        assert_eq!(names, ["a.tar", "a (2).tar", "a (3).tar"]);
        drop(Reserved::new(&folder, ".hidden").unwrap());
        assert!(!folder.join(".hidden").exists());
        assert!(Reserved::new(&folder.join("not there"), "x").is_err());
        (4..1000).for_each(|n| std::fs::write(folder.join(format!("a ({n}).tar")), "").unwrap());
        assert!(Reserved::new(&folder, "a.tar").is_err(), "it does not look for one for ever");
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn pictures_do_not_fill_the_memory() {
        let mut t = Transfers::default();
        (0..20).for_each(|id| t.keep_picture(id, "image/png", vec![0; 10 << 20].into()));
        assert_eq!(t.pictures.iter().map(|p| p.0).collect::<Vec<_>>(), [14, 15, 16, 17, 18, 19]);
    }
}
