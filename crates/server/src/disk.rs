//! Writes to the disk, in the order asked for. That can take long, and voices must not wait
//! for it.

use crate::write_private;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, sync_channel, Sender, SyncSender};

enum Job {
    /// Added at the end of a file, which is created if needed.
    Append(PathBuf, Vec<u8>),
    /// Whole or not at all.
    Replace(PathBuf, Vec<u8>),
    Remove(PathBuf),
    Flush(SyncSender<()>),
}

pub(crate) struct Disk(Sender<Job>);

impl Default for Disk {
    fn default() -> Self {
        let (jobs, queue) = channel();
        std::thread::spawn(move || {
            let mut fine = true;
            for job in queue {
                let result = match job {
                    Job::Append(path, data) => append(&path, &data),
                    Job::Replace(path, data) => replace(&path, &data),
                    Job::Remove(path) => {
                        let _ = std::fs::remove_file(path);
                        continue;
                    }
                    Job::Flush(done) => {
                        let _ = done.send(());
                        continue;
                    }
                };
                // Once, and not for every message on a full disk.
                if let (Err(e), true) = (&result, fine) {
                    println!("Could not be saved: {e:#}");
                }
                fine = result.is_ok();
            }
        });
        Self(jobs)
    }
}

impl Disk {
    pub fn append(&self, path: &Path, data: Vec<u8>) {
        let _ = self.0.send(Job::Append(path.into(), data));
    }

    pub fn replace(&self, path: &Path, data: Vec<u8>) {
        let _ = self.0.send(Job::Replace(path.into(), data));
    }

    pub fn remove(&self, path: PathBuf) {
        let _ = self.0.send(Job::Remove(path));
    }

    /// Waits until all of it is done.
    pub fn flush(&self) {
        let (done, wait) = sync_channel(1);
        let _ = self.0.send(Job::Flush(done));
        let _ = wait.recv();
    }
}

fn append(path: &Path, data: &[u8]) -> anyhow::Result<()> {
    if !path.exists() {
        return write_private(path, data);
    }
    Ok(std::fs::OpenOptions::new().append(true).open(path)?.write_all(data)?)
}

pub(crate) fn replace(path: &Path, data: &[u8]) -> anyhow::Result<()> {
    let new = path.with_extension("new");
    let _ = std::fs::remove_file(&new);
    write_private(&new, data)?;
    Ok(std::fs::rename(&new, path)?)
}
