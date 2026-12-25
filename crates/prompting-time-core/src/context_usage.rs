//! How full a conversation's context is, as its provider's session reports it, kept in
//! eevee-chat's [`ContextTokens`] shape so the composer's ring means what a plugin chat's means.
//!
//! The session's reports ([`ContextReport`]) fold in as eevee-chat's host folds eevee's events: a
//! size sets what the context holds, keeping the window known before when it names none; a
//! compaction makes it 0 until the next size; a turn's usage, which each report gives as the
//! turn's so far, is the last turn's and is added to the total the conversation had before the
//! turn. `compacts_at` is the budget the turn ran with. A conversation whose session changes, a
//! handoff to another provider or a new session, starts from that session's first report
//! (`Store::bind_owned_native_session_with_group`).

use serde::{Deserialize, Serialize};

pub use eevee_chat::format::{ContextTokens, Tokens};

/// What a session says about its context, from eevee's `ContextSize`, `Compacted`, and `Usage`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum ContextReport {
    /// The context holds `used` tokens, in a window of `window` when the CLI says it.
    Size { used: u64, window: Option<u64> },
    /// The CLI compacted the context, to a size its next report says.
    Compacted,
    /// The turn has used `tokens` so far.
    Turn { tokens: Tokens },
}

/// A turn's context as its reports arrive: the conversation's when the turn started, and its
/// total then.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ContextFold {
    context: Option<ContextTokens>,
    total_before: Tokens,
}

impl ContextFold {
    /// A turn of a conversation whose context is `context`, unknown when None.
    pub(crate) fn new(context: Option<ContextTokens>) -> Self {
        Self {
            context,
            total_before: context.map(|known| known.turns_total).unwrap_or_default(),
        }
    }

    /// The context once `report` is in, compacting at `budget`.
    pub(crate) fn apply(&mut self, report: ContextReport, budget: Option<u64>) -> ContextTokens {
        let total_before = self.total_before;
        let context = self.context.get_or_insert(ContextTokens {
            used: 0,
            window: None,
            compacts_at: budget,
            last_turn: None,
            turns_total: Tokens::default(),
        });
        context.compacts_at = budget;
        match report {
            ContextReport::Size { used, window } => {
                context.used = used;
                context.window = window.or(context.window);
            }
            ContextReport::Compacted => context.used = 0,
            ContextReport::Turn { tokens } => {
                context.last_turn = Some(tokens);
                context.turns_total = total_before.plus(tokens);
            }
        }
        *context
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(input: u64) -> Tokens {
        Tokens {
            input,
            ..Tokens::default()
        }
    }

    #[test]
    fn a_turn_counts_its_latest_usage_once_and_a_size_keeps_the_window_it_doesnt_name() {
        let mut fold = ContextFold::new(None);
        let only_usage = fold.apply(ContextReport::Turn { tokens: tokens(10) }, None);
        assert_eq!(
            only_usage,
            ContextTokens {
                used: 0,
                window: None,
                compacts_at: None,
                last_turn: Some(tokens(10)),
                turns_total: tokens(10),
            }
        );
        fold.apply(
            ContextReport::Size {
                used: 7,
                window: Some(100),
            },
            Some(50),
        );
        fold.apply(ContextReport::Turn { tokens: tokens(15) }, Some(50));
        let sized = fold.apply(
            ContextReport::Size {
                used: 9,
                window: None,
            },
            Some(50),
        );
        assert_eq!(
            sized,
            ContextTokens {
                used: 9,
                window: Some(100),
                compacts_at: Some(50),
                last_turn: Some(tokens(15)),
                turns_total: tokens(15),
            }
        );

        let mut next = ContextFold::new(Some(sized));
        let compacted = next.apply(ContextReport::Compacted, Some(50));
        assert_eq!(compacted.used, 0);
        assert_eq!(compacted.last_turn, Some(tokens(15)));
        let turned = next.apply(ContextReport::Turn { tokens: tokens(4) }, Some(50));
        assert_eq!(turned.turns_total, tokens(19));
    }
}
