//! Thread disque : garde en mémoire ce que la lecture va bientôt demander.

use std::ops::Range;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::Thread;
use std::time::{Duration, Instant};

use crate::disk::Fetch;
use crate::engine::{Command, MAX_TRACKS, Shared};
use crate::playlist::Playlist;
use crate::transport::upcoming;

/// Avance de lecture : couvre un disque lent ou occupé.
const LOOKAHEAD_SECONDS: u64 = 3;
/// Pages chargées avant de vérifier si la tête de lecture a sauté.
const BATCH: usize = 16;
const PLAYING_PERIOD: Duration = Duration::from_millis(20);
const IDLE_PERIOD: Duration = Duration::from_millis(200);
/// Une page reste protégée ce temps après sa dernière demande : l'ancien contenu
/// d'une piste finit de s'éteindre quand le nouveau est déjà demandé.
const HOLD: Duration = Duration::from_millis(200);
/// Durée pendant laquelle la destination d'un saut est chargée d'avance.
const SEEK_HINT: Duration = Duration::from_secs(1);

/// Ce que le moteur va jouer, vu du thread de contrôle. Le thread audio n'y
/// touche jamais.
#[derive(Default)]
struct Plan {
    /// Une place par piste, jusqu'à la dernière qui a servi.
    playlists: Vec<Option<Arc<Playlist>>>,
    loop_range: Option<Range<u64>>,
    recording: bool,
    seek: Option<(u64, Instant)>,
    stopped: bool,
}

#[derive(Default)]
struct State {
    plan: Mutex<Plan>,
    error: Mutex<Option<String>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Côté contrôle. Le thread ne démarre qu'au premier clip lu depuis le disque.
pub(crate) struct Streamer {
    state: Arc<State>,
    worker: Option<Thread>,
}

impl Streamer {
    pub fn new() -> Self {
        Self {
            state: Arc::default(),
            worker: None,
        }
    }

    /// Prend note d'une commande avant son envoi au moteur.
    pub fn observe(&mut self, command: &Command, shared: &Arc<Shared>, sample_rate: u32) {
        let mut needs_worker = false;
        {
            let mut plan = lock(&self.state.plan);
            match command {
                Command::SetPlaylist { track, playlist } => {
                    if *track < MAX_TRACKS {
                        if plan.playlists.len() <= *track {
                            plan.playlists.resize(*track + 1, None);
                        }
                        plan.playlists[*track].clone_from(playlist);
                    }
                    needs_worker = playlist.as_ref().is_some_and(|p| p.reads_disk());
                }
                Command::SetLoop(range) => plan.loop_range.clone_from(range),
                Command::SetRecording(recording) => plan.recording = *recording,
                Command::Seek(frame) => plan.seek = Some((*frame, Instant::now())),
                Command::Play => {}
                _ => return,
            }
        }
        if needs_worker && self.worker.is_none() {
            let (state, shared) = (Arc::clone(&self.state), Arc::clone(shared));
            let spawned = std::thread::Builder::new()
                .name("rustudio-disque".to_owned())
                .spawn(move || run(&state, &shared, sample_rate));
            match spawned {
                Ok(worker) => self.worker = Some(worker.thread().clone()),
                Err(error) => *lock(&self.state.error) = Some(error.to_string()),
            }
        }
        if let Some(worker) = &self.worker {
            worker.unpark();
        }
    }

    pub fn take_error(&self) -> Option<String> {
        lock(&self.state.error).take()
    }
}

impl Drop for Streamer {
    fn drop(&mut self) {
        lock(&self.state.plan).stopped = true;
        if let Some(worker) = &self.worker {
            worker.unpark();
        }
    }
}

fn run(state: &State, shared: &Shared, sample_rate: u32) {
    let lookahead = u64::from(sample_rate) * LOOKAHEAD_SECONDS;
    loop {
        let now = Instant::now();
        let playhead = shared.playhead.load(Ordering::Relaxed);
        let mut starts = vec![playhead];
        let (playlists, loop_range) = {
            let plan = lock(&state.plan);
            if plan.stopped {
                return;
            }
            if let Some((frame, at)) = plan.seek
                && now.saturating_duration_since(at) < SEEK_HINT
            {
                starts.push(frame);
            }
            let loop_range = plan.loop_range.clone().filter(|_| !plan.recording);
            (plan.playlists.clone(), loop_range)
        };

        // Pages voulues, la plus urgente d'abord.
        let mut wanted = Vec::new();
        for start in starts {
            for (range, delay) in upcoming(start, loop_range.as_ref(), lookahead, lookahead / 100) {
                for playlist in playlists.iter().flatten() {
                    playlist.disk_pages(&range, |clip, page, distance| {
                        wanted.push((delay + distance, clip, page));
                    });
                }
            }
        }
        wanted.sort_by_key(|(distance, _, _)| *distance);

        let mut loaded = 0;
        for (_, clip, page) in wanted {
            match clip.fetch(page, now, HOLD) {
                Ok(Fetch::AlreadyThere) => {}
                Ok(Fetch::Loaded) => loaded += 1,
                // Ne pas prolonger les pages plus lointaines : elles se libéreront.
                Ok(Fetch::Full) => break,
                Err(error) => {
                    *lock(&state.error) = Some(error.to_string());
                    loaded += 1;
                }
            }
            if loaded >= BATCH {
                break;
            }
        }
        if loaded < BATCH {
            let playing = shared.playing.load(Ordering::Relaxed);
            std::thread::park_timeout(if playing { PLAYING_PERIOD } else { IDLE_PERIOD });
        }
    }
}
