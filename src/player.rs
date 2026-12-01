//! Per-board playback bookkeeping: what is playing, the queue behind it, the history, endless
//! shuffle and "Play all". Pure data and decisions (no audio, no UI), so it can be tested on its
//! own. The session calls it when the engine reports something and plays whatever it returns.

use crate::models::{PlayingSound, Sound};
use std::collections::{HashMap, VecDeque};

/// Which sounds of a board are shown (and therefore shuffled / played by "Play all").
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum TagFilter {
    #[default]
    All,
    /// Sounds that carry no tag.
    NoTag,
    Tag(String),
}

impl TagFilter {
    pub fn matches(&self, sound: &Sound) -> bool {
        match self {
            TagFilter::All => true,
            TagFilter::NoTag => sound.tags.is_empty(),
            TagFilter::Tag(tag) => sound.tags.iter().any(|t| t == tag),
        }
    }
}

#[derive(Debug, Default)]
pub struct BoardPlay {
    pub playing: Option<PlayingSound>,
    pub queue: VecDeque<u32>,
    pub history: Vec<u32>,
    pub shuffle: bool,
    /// The tag filter shuffle was started under.
    pub shuffle_filter: TagFilter,
    pub play_all: bool,
}

/// What to start after something ended.
#[derive(Debug, PartialEq, Eq)]
pub enum Next {
    /// `no_repeat`: shuffle must never loop its pick, a looping sound would never finish and
    /// the auto-advance chain would freeze.
    Play {
        sound: u32,
        no_repeat: bool,
    },
    Idle,
}

pub struct Player {
    boards: HashMap<u32, BoardPlay>,
    rng: u64,
}

impl Default for Player {
    fn default() -> Self {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9E37_79B9_7F4A_7C15);
        Player::with_seed(seed)
    }
}

impl Player {
    pub fn with_seed(seed: u64) -> Self {
        Player {
            boards: HashMap::new(),
            rng: seed | 1,
        }
    }

    fn next_random(&mut self) -> u64 {
        // xorshift64*: plenty for shuffling a soundboard
        let mut x = self.rng;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    pub fn get(&self, board: u32) -> Option<&BoardPlay> {
        self.boards.get(&board)
    }

    pub fn board(&mut self, board: u32) -> &mut BoardPlay {
        self.boards.entry(board).or_default()
    }

    /// Forgets everything about a board that no longer exists.
    pub fn remove_board(&mut self, board: u32) {
        self.boards.remove(&board);
    }

    /// A random pick from `pool`, avoiding `exclude` when there is another option so shuffle
    /// does not immediately repeat the sound that just played.
    pub fn pick_random(&mut self, pool: &[u32], exclude: Option<u32>) -> Option<u32> {
        let candidates: Vec<u32> = match exclude {
            Some(e) if pool.len() > 1 => pool.iter().copied().filter(|id| *id != e).collect(),
            _ => pool.to_vec(),
        };
        if candidates.is_empty() {
            return None;
        }
        let i = (self.next_random() % candidates.len() as u64) as usize;
        Some(candidates[i])
    }

    /// Fisher-Yates, used to randomize "Play all" and album order.
    pub fn shuffled(&mut self, mut items: Vec<u32>) -> Vec<u32> {
        for i in (1..items.len()).rev() {
            let j = (self.next_random() % (i as u64 + 1)) as usize;
            items.swap(i, j);
        }
        items
    }

    /// The engine started a sound on `board`. Whatever was playing there before goes into the
    /// history, so "previous" works however the sound was started (click, hotkey, queue).
    pub fn on_played(&mut self, board: u32, played: PlayingSound) {
        let b = self.board(board);
        if let Some(prev) = &b.playing {
            if prev.sound.id != played.sound.id {
                let id = prev.sound.id;
                b.history.push(id);
            }
        }
        b.playing = Some(played);
    }

    /// Position/pause updates for the sound playing on `board`.
    pub fn on_progress(&mut self, board: u32, update: &PlayingSound) {
        if let Some(p) = self.board(board).playing.as_mut() {
            if p.id == update.id {
                p.read_in_ms = update.read_in_ms;
                p.paused = update.paused;
            }
        }
    }

    /// A sound reached its natural end. `pool` is the board's sounds under the shuffle filter.
    pub fn on_finished(&mut self, board: u32, finished: u32, pool: &[u32]) -> Next {
        let b = self.board(board);
        if let Some(next) = b.queue.pop_front() {
            b.history.push(finished);
            return Next::Play {
                sound: next,
                no_repeat: false,
            };
        }
        if b.shuffle {
            b.history.push(finished);
            return match self.pick_random(pool, Some(finished)) {
                Some(sound) => Next::Play {
                    sound,
                    no_repeat: true,
                },
                None => Next::Idle,
            };
        }
        b.playing = None;
        // the last sound of a "Play all" just ended
        b.play_all = false;
        Next::Idle
    }

    pub fn can_skip_next(&self, board: u32, pool_len: usize) -> bool {
        self.get(board)
            .is_some_and(|b| !b.queue.is_empty() || (b.shuffle && pool_len > 0))
    }

    pub fn can_skip_previous(&self, board: u32) -> bool {
        self.get(board).is_some_and(|b| !b.history.is_empty())
    }

    /// "Next": the head of the queue, or a random pick while shuffling.
    pub fn skip_next(&mut self, board: u32, pool: &[u32]) -> Next {
        let current = self
            .get(board)
            .and_then(|b| b.playing.as_ref().map(|p| p.sound.id));
        let b = self.board(board);
        let (sound, no_repeat) = if let Some(head) = b.queue.pop_front() {
            (head, false)
        } else if b.shuffle {
            match self.pick_random(pool, current) {
                Some(s) => (s, true),
                None => return Next::Idle,
            }
        } else {
            return Next::Idle;
        };
        if let Some(cur) = current {
            self.board(board).history.push(cur);
        }
        Next::Play { sound, no_repeat }
    }

    /// "Previous": the last sound of the history; the one playing goes back to the queue head.
    pub fn skip_previous(&mut self, board: u32) -> Next {
        let b = self.board(board);
        let Some(prev) = b.history.pop() else {
            return Next::Idle;
        };
        if let Some(cur) = b.playing.as_ref().map(|p| p.sound.id) {
            b.queue.push_front(cur);
        }
        Next::Play {
            sound: prev,
            no_repeat: false,
        }
    }

    pub fn add_to_queue(&mut self, board: u32, sound: u32) {
        self.board(board).queue.push_back(sound);
    }

    pub fn remove_from_queue(&mut self, board: u32, index: usize) {
        let b = self.board(board);
        if index < b.queue.len() {
            b.queue.remove(index);
        }
    }

    pub fn clear_queue(&mut self, board: u32) {
        let b = self.board(board);
        b.queue.clear();
        b.play_all = false;
    }

    /// "Play all": returns the sound to start now; the others are queued behind it. Cancels
    /// shuffle (it would pick up again once the queue runs dry).
    pub fn start_play_all(
        &mut self,
        board: u32,
        sounds: Vec<u32>,
        shuffle_order: bool,
    ) -> Option<u32> {
        if sounds.is_empty() {
            return None;
        }
        let ordered = if shuffle_order {
            self.shuffled(sounds)
        } else {
            sounds
        };
        let b = self.board(board);
        b.shuffle = false;
        let mut iter = ordered.into_iter();
        let first = iter.next();
        b.queue = iter.collect();
        b.play_all = true;
        first
    }

    /// Plays a set of sounds through the queue (an album): first now, the rest behind it.
    pub fn start_sequence(
        &mut self,
        board: u32,
        sounds: Vec<u32>,
        shuffle_order: bool,
    ) -> Option<u32> {
        if sounds.is_empty() {
            return None;
        }
        let ordered = if shuffle_order {
            self.shuffled(sounds)
        } else {
            sounds
        };
        let mut iter = ordered.into_iter();
        let first = iter.next();
        self.board(board).queue = iter.collect();
        first
    }

    pub fn stop_play_all(&mut self, board: u32) {
        let b = self.board(board);
        b.play_all = false;
        b.queue.clear();
    }

    /// Switches endless shuffle on or off. On: returns the first sound to start (and cancels a
    /// running "Play all"). Off: the caller stops what is playing.
    pub fn toggle_shuffle(&mut self, board: u32, filter: TagFilter, pool: &[u32]) -> Option<u32> {
        if self.board(board).shuffle {
            let b = self.board(board);
            b.shuffle = false;
            b.shuffle_filter = TagFilter::All;
            return None;
        }
        if pool.is_empty() {
            return None;
        }
        let first = self.pick_random(pool, None);
        let b = self.board(board);
        b.shuffle = true;
        b.shuffle_filter = filter;
        if b.play_all {
            b.play_all = false;
            b.queue.clear();
        }
        first
    }

    /// A user-picked sound ends "Play all" unless something is still queued behind it.
    pub fn on_manual_play(&mut self, board: u32) {
        let b = self.board(board);
        if b.play_all && b.queue.is_empty() {
            b.play_all = false;
        }
    }

    pub fn clear_playing(&mut self, board: u32) {
        self.board(board).playing = None;
    }

    pub fn clear_all_playing(&mut self) {
        for b in self.boards.values_mut() {
            b.playing = None;
            b.play_all = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snd(id: u32) -> PlayingSound {
        PlayingSound {
            id: id + 1000,
            length_in_ms: 1000,
            read_in_ms: 0,
            paused: false,
            repeat: false,
            sound: Sound {
                id,
                name: format!("s{id}"),
                ..Default::default()
            },
        }
    }

    #[test]
    fn finishing_pops_the_queue_and_records_history() {
        let mut p = Player::with_seed(1);
        p.add_to_queue(0, 2);
        p.add_to_queue(0, 3);
        assert_eq!(
            p.on_finished(0, 1, &[1, 2, 3]),
            Next::Play {
                sound: 2,
                no_repeat: false
            }
        );
        assert_eq!(p.get(0).unwrap().history, vec![1]);
        assert_eq!(p.get(0).unwrap().queue, VecDeque::from(vec![3]));
    }

    #[test]
    fn finishing_with_nothing_queued_goes_idle_and_ends_play_all() {
        let mut p = Player::with_seed(1);
        p.on_played(0, snd(1));
        p.board(0).play_all = true;
        assert_eq!(p.on_finished(0, 1, &[1]), Next::Idle);
        let b = p.get(0).unwrap();
        assert!(b.playing.is_none() && !b.play_all);
    }

    #[test]
    fn shuffle_never_repeats_the_sound_that_just_ended_and_never_loops() {
        let mut p = Player::with_seed(7);
        p.board(0).shuffle = true;
        for _ in 0..50 {
            match p.on_finished(0, 2, &[1, 2, 3]) {
                Next::Play { sound, no_repeat } => {
                    assert_ne!(sound, 2);
                    assert!(no_repeat);
                }
                Next::Idle => panic!("shuffle must keep going"),
            }
        }
    }

    #[test]
    fn shuffle_with_a_single_sound_repeats_it_rather_than_stopping() {
        let mut p = Player::with_seed(7);
        p.board(0).shuffle = true;
        assert_eq!(
            p.on_finished(0, 5, &[5]),
            Next::Play {
                sound: 5,
                no_repeat: true
            }
        );
    }

    #[test]
    fn a_new_sound_pushes_the_previous_one_into_the_history_once() {
        let mut p = Player::with_seed(1);
        p.on_played(0, snd(1));
        p.on_played(0, snd(1)); // the same sound restarted: not a history entry
        p.on_played(0, snd(2));
        assert_eq!(p.get(0).unwrap().history, vec![1]);
    }

    #[test]
    fn previous_replays_the_history_and_requeues_the_current_sound() {
        let mut p = Player::with_seed(1);
        p.on_played(0, snd(1));
        p.on_played(0, snd(2));
        assert!(p.can_skip_previous(0));
        assert_eq!(
            p.skip_previous(0),
            Next::Play {
                sound: 1,
                no_repeat: false
            }
        );
        assert_eq!(p.get(0).unwrap().queue, VecDeque::from(vec![2]));
        assert!(!p.can_skip_previous(0));
        assert_eq!(p.skip_previous(0), Next::Idle);
    }

    #[test]
    fn next_prefers_the_queue_then_shuffle_and_is_unavailable_otherwise() {
        let mut p = Player::with_seed(3);
        assert!(!p.can_skip_next(0, 3));
        assert_eq!(p.skip_next(0, &[1, 2, 3]), Next::Idle);
        p.on_played(0, snd(1));
        p.add_to_queue(0, 3);
        assert_eq!(
            p.skip_next(0, &[1, 2, 3]),
            Next::Play {
                sound: 3,
                no_repeat: false
            }
        );
        assert_eq!(p.get(0).unwrap().history, vec![1]);

        p.board(0).shuffle = true;
        assert!(p.can_skip_next(0, 3));
        assert!(matches!(
            p.skip_next(0, &[1, 2, 3]),
            Next::Play {
                no_repeat: true,
                ..
            }
        ));
        assert!(!p.can_skip_next(1, 3), "state is per board");
    }

    #[test]
    fn play_all_starts_the_first_and_queues_the_rest() {
        let mut p = Player::with_seed(1);
        p.board(0).shuffle = true;
        assert_eq!(p.start_play_all(0, vec![4, 5, 6], false), Some(4));
        let b = p.get(0).unwrap();
        assert_eq!(b.queue, VecDeque::from(vec![5, 6]));
        assert!(b.play_all && !b.shuffle);
        assert_eq!(p.start_play_all(0, vec![], false), None);
    }

    #[test]
    fn play_all_shuffled_plays_every_sound_exactly_once() {
        let mut p = Player::with_seed(42);
        let ids: Vec<u32> = (1..=20).collect();
        let first = p.start_play_all(0, ids.clone(), true).unwrap();
        let mut all: Vec<u32> = std::iter::once(first)
            .chain(p.get(0).unwrap().queue.iter().copied())
            .collect();
        assert_ne!(
            all, ids,
            "20 sounds staying in order would be a 1 in 2.4e18 coincidence"
        );
        all.sort_unstable();
        assert_eq!(all, ids);
    }

    #[test]
    fn stopping_play_all_clears_the_queue() {
        let mut p = Player::with_seed(1);
        p.start_play_all(0, vec![1, 2, 3], false);
        p.stop_play_all(0);
        let b = p.get(0).unwrap();
        assert!(b.queue.is_empty() && !b.play_all);
    }

    #[test]
    fn picking_a_sound_by_hand_ends_play_all_only_when_the_queue_is_empty() {
        let mut p = Player::with_seed(1);
        p.start_play_all(0, vec![1, 2], false);
        p.on_manual_play(0);
        assert!(p.get(0).unwrap().play_all, "a sound is still queued behind");
        p.board(0).queue.clear();
        p.on_manual_play(0);
        assert!(!p.get(0).unwrap().play_all);
    }

    #[test]
    fn toggling_shuffle_on_cancels_play_all_and_remembers_the_filter() {
        let mut p = Player::with_seed(1);
        p.start_play_all(0, vec![1, 2, 3], false);
        let first = p.toggle_shuffle(0, TagFilter::Tag("fx".into()), &[1, 2, 3]);
        assert!(first.is_some());
        let b = p.get(0).unwrap();
        assert!(b.shuffle && !b.play_all && b.queue.is_empty());
        assert_eq!(b.shuffle_filter, TagFilter::Tag("fx".into()));
        assert_eq!(p.toggle_shuffle(0, TagFilter::All, &[1, 2, 3]), None);
        assert!(!p.get(0).unwrap().shuffle);
        assert_eq!(
            p.toggle_shuffle(0, TagFilter::All, &[]),
            None,
            "nothing to shuffle"
        );
        assert!(!p.get(0).unwrap().shuffle);
    }

    #[test]
    fn progress_only_updates_the_matching_playing_sound() {
        let mut p = Player::with_seed(1);
        p.on_played(0, snd(1));
        let mut other = snd(2);
        other.read_in_ms = 500;
        p.on_progress(0, &other);
        assert_eq!(p.get(0).unwrap().playing.as_ref().unwrap().read_in_ms, 0);
        let mut same = snd(1);
        same.read_in_ms = 700;
        p.on_progress(0, &same);
        assert_eq!(p.get(0).unwrap().playing.as_ref().unwrap().read_in_ms, 700);
    }

    #[test]
    fn tag_filters_match_the_right_sounds() {
        let tagged = Sound {
            tags: vec!["a".into()],
            ..Default::default()
        };
        let bare = Sound::default();
        assert!(TagFilter::All.matches(&tagged) && TagFilter::All.matches(&bare));
        assert!(TagFilter::NoTag.matches(&bare) && !TagFilter::NoTag.matches(&tagged));
        assert!(
            TagFilter::Tag("a".into()).matches(&tagged)
                && !TagFilter::Tag("a".into()).matches(&bare)
        );
    }

    #[test]
    fn removing_a_board_forgets_its_queue_and_history() {
        let mut p = Player::with_seed(1);
        p.add_to_queue(5, 1);
        p.remove_board(5);
        assert!(p.get(5).is_none());
    }
}
