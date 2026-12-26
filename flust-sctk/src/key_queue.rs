//! Keys go to the app one after the other: the next one is sent when the app
//! has answered the one before.
//!
//! The answer says whether the app has handled the key, for example as a
//! shortcut. Only if it has not is the key's text written into the text field.
//! What the app does to the text field because of the key, such as setting
//! another text, is known by then. Flutter's embedder for Windows does the
//! same.

use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

/// How long to wait for an answer. The app answers within a millisecond or
/// so, unless it is busy.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(1);

/// How often the event loop goes round, at least, before an answer is given
/// up. Dart runs in the event loop: while the app is busy, no time is too long,
/// but its answer is there after two or three rounds.
const ANSWER_ROUNDS: u32 = 10;

/// What comes before the next input can be sent. `E` is a key event, `T` what
/// it writes, and `A` something else that is done in turn.
#[derive(Debug, PartialEq)]
pub(crate) enum Step<E, T, A> {
    /// Send the event. Its answer goes to [`KeyQueue::answer`], with the id.
    Send(u64, E),
    /// The app has not handled the key: write its text.
    Write(T),
    Run(A),
}

enum Input<E, T, A> {
    Key {
        event: E,
        text: Option<T>,
        is_repeat: bool,
    },
    Action(A),
}

/// The event that was sent last.
struct Sent<T> {
    id: u64,
    text: Option<T>,
    /// Whether the app has handled it, once that is known.
    handled: Option<bool>,
    since: Instant,
    rounds: u32,
}

pub(crate) struct KeyQueue<E, T, A> {
    inputs: VecDeque<Input<E, T, A>>,
    sent: Option<Sent<T>>,
    last_id: u64,
    /// Whether the app answers at all. While it does not, nothing waits.
    app_answers: bool,
}

impl<E, T, A> KeyQueue<E, T, A> {
    pub(crate) fn new() -> Self {
        Self {
            inputs: VecDeque::new(),
            sent: None,
            last_id: 0,
            app_answers: true,
        }
    }

    /// Whether what is added now has to wait.
    pub(crate) fn is_busy(&self) -> bool {
        self.sent.is_some() || !self.inputs.is_empty()
    }

    pub(crate) fn push_key(&mut self, event: E, text: Option<T>) {
        self.inputs.push_back(Input::Key {
            event,
            text,
            is_repeat: false,
        });
    }

    /// Adds the repeat of a key that is held. If the app is too slow for them,
    /// they are left out: they would pile up, and the key would go on to
    /// repeat after it is up.
    pub(crate) fn push_repeat(&mut self, event: E, text: Option<T>) {
        let is_behind = self.inputs.iter().any(|input| {
            matches!(
                input,
                Input::Key {
                    is_repeat: true,
                    ..
                }
            )
        });
        if !is_behind {
            self.inputs.push_back(Input::Key {
                event,
                text,
                is_repeat: true,
            });
        }
    }

    /// Adds something that is not a key, but has to keep its place among them.
    pub(crate) fn push_action(&mut self, action: A) {
        self.inputs.push_back(Input::Action(action));
    }

    /// The app has answered the event `id`.
    pub(crate) fn answer(&mut self, id: u64, handled: bool) {
        // An answer to an older event does not say that there will be more.
        if id == self.last_id {
            self.app_answers = true;
        }
        if let Some(sent) = self.sent.as_mut().filter(|sent| sent.id == id) {
            sent.handled = Some(handled);
        }
    }

    /// To be called in every round of the event loop. Returns whether an
    /// answer was given up. The key then counts as not handled, and nothing
    /// waits for an answer until the app gives one again.
    pub(crate) fn give_up(&mut self, now: Instant) -> bool {
        let Some(sent) = self.sent.as_mut().filter(|sent| sent.handled.is_none()) else {
            return false;
        };
        sent.rounds += 1;
        if now < sent.since + ANSWER_TIMEOUT || sent.rounds < ANSWER_ROUNDS {
            return false;
        }
        sent.handled = Some(false);
        self.app_answers = false;
        true
    }

    /// When to call [`Self::give_up`] at the latest.
    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.sent.as_ref().map(|sent| sent.since + ANSWER_TIMEOUT)
    }

    /// What to do now, if there is something. To be called until there is not.
    pub(crate) fn next(&mut self, now: Instant) -> Option<Step<E, T, A>> {
        if let Some(sent) = self.sent.take() {
            match (sent.handled, sent.text) {
                (None, text) => {
                    self.sent = Some(Sent { text, ..sent });
                    return None;
                }
                (Some(false), Some(text)) => return Some(Step::Write(text)),
                (Some(_), _) => {}
            }
        }

        match self.inputs.pop_front()? {
            Input::Key { event, text, .. } => {
                self.last_id += 1;
                self.sent = Some(Sent {
                    id: self.last_id,
                    text,
                    handled: (!self.app_answers).then_some(false),
                    since: now,
                    rounds: 0,
                });
                Some(Step::Send(self.last_id, event))
            }
            Input::Action(action) => Some(Step::Run(action)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Queue = KeyQueue<&'static str, char, &'static str>;
    type Steps = Vec<Step<&'static str, char, &'static str>>;

    /// Everything that can be done now.
    fn steps(queue: &mut Queue, now: Instant) -> Steps {
        std::iter::from_fn(|| queue.next(now)).collect()
    }

    /// Lets the event loop go round until the queue gives up. Returns whether
    /// it has.
    fn go_round(queue: &mut Queue, now: Instant) -> bool {
        (0..ANSWER_ROUNDS).any(|_| queue.give_up(now))
    }

    #[test]
    fn a_key_waits_for_the_answer_to_the_one_before() {
        let now = Instant::now();
        let mut queue = Queue::new();
        queue.push_key("a down", Some('a'));
        queue.push_key("a up", None);
        queue.push_key("b down", Some('b'));

        assert_eq!(steps(&mut queue, now), [Step::Send(1, "a down")]);
        assert!(queue.is_busy());
        queue.answer(1, false);
        assert_eq!(
            steps(&mut queue, now),
            [Step::Write('a'), Step::Send(2, "a up")]
        );
        queue.answer(2, false);
        assert_eq!(steps(&mut queue, now), [Step::Send(3, "b down")]);
        queue.answer(3, false);
        assert_eq!(steps(&mut queue, now), [Step::Write('b')]);
        assert!(!queue.is_busy());
        assert_eq!(queue.deadline(), None);
    }

    #[test]
    fn a_key_that_the_app_handles_writes_nothing() {
        let now = Instant::now();
        let mut queue = Queue::new();
        queue.push_key("x down", Some('x'));
        assert_eq!(steps(&mut queue, now), [Step::Send(1, "x down")]);
        queue.answer(1, true);
        assert_eq!(steps(&mut queue, now), []);
        assert!(!queue.is_busy());
    }

    #[test]
    fn an_action_keeps_its_place() {
        let now = Instant::now();
        let mut queue = Queue::new();
        queue.push_key("a down", Some('a'));
        queue.push_action("focus lost");
        queue.push_key("b down", None);
        assert_eq!(steps(&mut queue, now), [Step::Send(1, "a down")]);
        queue.answer(1, false);
        assert_eq!(
            steps(&mut queue, now),
            [
                Step::Write('a'),
                Step::Run("focus lost"),
                Step::Send(2, "b down")
            ]
        );
    }

    #[test]
    fn repeats_do_not_pile_up() {
        let now = Instant::now();
        let mut queue = Queue::new();
        queue.push_key("a down", Some('a'));
        assert_eq!(steps(&mut queue, now), [Step::Send(1, "a down")]);
        for _ in 0..5 {
            queue.push_repeat("a repeat", Some('a'));
        }
        queue.push_key("a up", None);

        queue.answer(1, false);
        assert_eq!(
            steps(&mut queue, now),
            [Step::Write('a'), Step::Send(2, "a repeat")]
        );
        queue.answer(2, false);
        assert_eq!(
            steps(&mut queue, now),
            [Step::Write('a'), Step::Send(3, "a up")]
        );
        queue.answer(3, false);
        assert_eq!(steps(&mut queue, now), []);
    }

    #[test]
    fn a_missing_answer_does_not_block_the_keys() {
        let now = Instant::now();
        let mut queue = Queue::new();
        queue.push_key("a down", Some('a'));
        assert_eq!(steps(&mut queue, now), [Step::Send(1, "a down")]);
        queue.push_key("a up", None);
        queue.push_key("b down", Some('b'));

        assert!(!go_round(&mut queue, now + ANSWER_TIMEOUT / 2));
        assert_eq!(steps(&mut queue, now), []);
        assert!(go_round(&mut queue, now + ANSWER_TIMEOUT));
        let everything = [
            Step::Write('a'),
            Step::Send(2, "a up"),
            Step::Send(3, "b down"),
            Step::Write('b'),
        ];
        assert_eq!(steps(&mut queue, now), everything);
        assert!(!queue.is_busy());

        // An older answer is of no use. One to the last event is: from then on,
        // keys wait again.
        queue.answer(1, true);
        queue.push_key("b up", None);
        assert_eq!(steps(&mut queue, now), [Step::Send(4, "b up")]);
        assert!(!queue.is_busy());
        queue.answer(4, false);
        queue.push_key("c down", Some('c'));
        assert_eq!(steps(&mut queue, now), [Step::Send(5, "c down")]);
        assert!(queue.is_busy());
    }

    #[test]
    fn a_busy_app_has_all_the_time_it_needs() {
        let now = Instant::now();
        let mut queue = Queue::new();
        queue.push_key("x down", Some('x'));
        assert_eq!(steps(&mut queue, now), [Step::Send(1, "x down")]);

        // One round of the event loop took a minute.
        let later = now + Duration::from_secs(60);
        assert!(!queue.give_up(later));
        assert_eq!(steps(&mut queue, later), []);
        queue.answer(1, true);
        assert!(!queue.give_up(later));
        assert_eq!(steps(&mut queue, later), []);
        assert!(!queue.is_busy());
    }

    #[test]
    fn an_answer_that_was_given_up_is_ignored() {
        let now = Instant::now();
        let mut queue = Queue::new();
        queue.push_key("a down", Some('a'));
        steps(&mut queue, now);
        assert!(go_round(&mut queue, now + ANSWER_TIMEOUT));
        assert_eq!(steps(&mut queue, now), [Step::Write('a')]);

        // It says that the app answers after all.
        queue.answer(1, false);
        assert_eq!(steps(&mut queue, now), []);
        queue.push_key("a up", None);
        assert_eq!(steps(&mut queue, now), [Step::Send(2, "a up")]);
        assert!(queue.is_busy());
    }
}
