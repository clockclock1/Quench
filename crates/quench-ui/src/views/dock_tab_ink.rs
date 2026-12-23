//! Ink-only motion for the workspace header. The ordered interactive tree always represents
//! the current model: no outgoing targets, moving hit boxes or pointer-driven timelines.
use super::DockTab;
use std::{collections::HashMap, rc::Rc, time::Instant};

const SETTLE_MS: u64 = crate::motion::FAST_MS;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Ink {
    pub x: f32,
    pub alpha: f32,
    pub selected_fill: f32,
}

impl Ink {
    const REST: Self = Self {
        x: 0.,
        alpha: 1.,
        selected_fill: 1.,
    };
}

#[derive(Clone, Copy)]
struct Run {
    from: Ink,
    at: Instant,
}
impl Run {
    fn sample(self, now: Instant) -> Option<Ink> {
        let elapsed = now.saturating_duration_since(self.at).as_secs_f64() * 1000.;
        if elapsed >= SETTLE_MS as f64 {
            return None;
        }
        let remaining = (1. - elapsed / SETTLE_MS as f64).powi(3) as f32;
        Some(Ink {
            x: self.from.x * remaining,
            alpha: 1. - (1. - self.from.alpha) * remaining,
            selected_fill: 1. - (1. - self.from.selected_fill) * remaining,
        })
    }
}

#[derive(Default)]
pub(super) struct StripInk {
    previous: Option<Rc<[DockTab]>>,
    active: Option<DockTab>,
    runs: HashMap<DockTab, Run>,
}

impl StripInk {
    pub fn reconcile(
        &mut self,
        order: &Rc<[DockTab]>,
        active: Option<DockTab>,
        now: Instant,
        reduced: bool,
    ) {
        let Some(old) = self.previous.as_deref() else {
            self.previous = Some(order.clone());
            self.active = active;
            return;
        };
        if reduced {
            self.runs.clear();
        } else {
            self.runs.retain(|_, run| run.sample(now).is_some());
        }
        let changed = old != order.as_ref();
        if !changed && active == self.active {
            return;
        }
        if !reduced {
            if changed {
                self.runs.retain(|tab, _| order.contains(tab));
            }
            let last_closed = changed
                && old.len() > order.len()
                && old.last().is_some_and(|tab| !order.contains(tab));
            for (index, tab) in order.iter().copied().enumerate() {
                let selected_now = Some(tab) == active && active != self.active;
                let before = changed
                    .then(|| old.iter().position(|t| *t == tab))
                    .flatten();
                let moved = changed && before != Some(index);
                let new_edge = last_closed && index + 1 == order.len();
                if !selected_now && !moved && !new_edge {
                    continue;
                }
                let mut from = self.ink(tab, now);
                if moved {
                    // A short lead-in at the destination, not FLIP of the interactive slot.
                    // Compound reversals start at the visible ink, with travel always bounded.
                    let lead = if before.is_none_or(|i| i > index) {
                        5.
                    } else {
                        -5.
                    };
                    from.x = (from.x + lead).clamp(-6., 6.);
                    from.alpha = from.alpha.min(if before.is_none() { 0.55 } else { 0.82 });
                } else if new_edge {
                    from.alpha = from.alpha.min(0.82);
                }
                if selected_now {
                    from.selected_fill = 0.5;
                }
                self.runs.insert(tab, Run { from, at: now });
            }
        }
        if changed {
            self.previous = Some(order.clone());
        }
        self.active = active;
    }
    pub fn ink(&self, tab: DockTab, now: Instant) -> Ink {
        self.runs
            .get(&tab)
            .and_then(|r| r.sample(now))
            .unwrap_or(Ink::REST)
    }
    pub fn moving(&self) -> bool {
        !self.runs.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    #[test]
    fn tab_ink_handles_add_reorder_close_retarget_without_hover_tails_at_native_cadences() {
        let a = DockTab::Page(10);
        let b = DockTab::Page(11);
        let c = DockTab::Page(12);
        for hz in [60, 120, 144, 240] {
            let now = Instant::now();
            let mut state = StripInk::default();
            let first = Rc::from([a, b]);
            let added = Rc::from([a, b, c]);
            let moved = Rc::from([c, a, b]);
            let closed = Rc::from([a, b]);
            state.reconcile(&first, Some(b), now, false);
            assert!(!state.moving());
            state.reconcile(&added, Some(c), now, false);
            let mut alpha = state.ink(c, now).alpha;
            assert!(alpha < 1.);
            for tick in 1..=hz / 15 {
                let t = now + Duration::from_secs_f64(tick as f64 / hz as f64);
                state.reconcile(&added, Some(c), t, false);
                let next = state.ink(c, t).alpha;
                assert!(next > alpha);
                alpha = next;
            }
            let change = now + Duration::from_millis(75);
            state.reconcile(&moved, Some(c), change, false);
            assert!(state.ink(a, change).x < 0.);
            state.reconcile(&closed, Some(b), change, false);
            assert!(!state.runs.contains_key(&c), "closed page has no ghost");
            let settle = change + Duration::from_millis(SETTLE_MS);
            state.reconcile(&closed, Some(b), settle, false);
            assert!(
                !state.moving(),
                "an idle header must stop scheduling frames"
            );
            assert_eq!(state.ink(b, settle), Ink::REST);
            state.reconcile(&closed, Some(a), settle, false);
            assert!(state.ink(a, settle).selected_fill < 1.);
            state.reconcile(&closed, Some(a), settle, true);
            assert!(!state.moving());
            state.reconcile(&added, Some(c), settle, true);
            assert_eq!(state.ink(c, settle), Ink::REST);
        }
    }
}
