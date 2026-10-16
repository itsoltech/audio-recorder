//! Reusable UI elements. Each one takes styles from its caller (`Styled`),
//! so spacing and size are decided where it is used.

mod choice;
pub mod dialogs;
mod indicators;
mod info;
mod text;
mod waveform;

pub use choice::{ChoiceButtons, OptionRow};
pub use indicators::{LevelBar, StatusDot};
pub use info::InfoTip;
pub use text::{Hint, LabeledValue, SectionTitle};
pub use waveform::Waveform;
