use crate::reload;
use crate::shared::{Control, FileStamp, Shared};
use std::path::PathBuf;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(20);
const SETTLE: Duration = Duration::from_millis(100);

struct Job {
    path: PathBuf,
    generation: u64,
    source: String,
}

pub fn spawn(shared: Arc<Shared>) -> std::io::Result<JoinHandle<()>> {
    std::thread::Builder::new()
        .name("vibevst reload".into())
        .spawn(move || run(&shared))
}

pub fn stop(shared: &Shared, handle: JoinHandle<()>) {
    shared.lock().stopping = true;
    shared.wake.notify_all();
    let _ = handle.join();
}

fn run(shared: &Arc<Shared>) {
    let mut control = shared.lock();
    while !control.stopping {
        drop(shared.retired.take());
        if let Some(job) = next_job(shared, &mut control) {
            drop(control);
            let name = job.path.file_name().map_or_else(
                || "program.vibe".into(),
                |n| n.to_string_lossy().into_owned(),
            );
            let result = reload::compile(shared.kind, &name, &job.source);
            control = shared.lock();
            let current = control.generation == job.generation
                && control.entry.as_deref() == Some(job.path.as_path());
            if current && !control.stopping {
                match result {
                    Ok(build) => reload::install(shared, &mut control, build, job.source),
                    Err(failure) => reload::reject(shared, &mut control, failure),
                }
            }
        }
        reload::refresh_runtime(shared, &mut control);
        reload::publish_status(&mut control);
        control = shared
            .wake
            .wait_timeout(control, POLL)
            .map_or_else(|poisoned| poisoned.into_inner().0, |(guard, _)| guard);
    }
    drop(shared.retired.take());
}

fn next_job(shared: &Shared, control: &mut Control) -> Option<Job> {
    let path = control.entry.clone()?;
    let stamp = FileStamp::read(&path);
    let due = if control.load_now {
        control.load_now = false;
        true
    } else if stamp != control.watched {
        control.changed_at = Some(Instant::now());
        false
    } else {
        control
            .changed_at
            .is_some_and(|changed| changed.elapsed() >= SETTLE)
    };
    control.watched = stamp;
    if !due {
        return None;
    }
    control.changed_at = None;
    match std::fs::read_to_string(&path) {
        Ok(source) if control.playing_source.as_ref() == Some(&source) => {
            reload::back_to_playing(shared, control);
            None
        }
        Ok(source) => Some(Job {
            path,
            generation: control.generation,
            source,
        }),
        Err(error) => {
            reload::unreadable(shared, control, &path, &error);
            None
        }
    }
}
