//! Reusable UI elements. Each one takes styles from its caller (`Styled`),
//! so spacing and size are decided where it is used.

pub mod buttons;
mod choice;
pub mod dialogs;
mod indicators;
mod info;
pub mod menu;
mod text;
mod waveform;

pub use choice::{ChoiceButtons, OptionRow};
pub use indicators::{LevelBar, Led, TapeCounter};
pub use info::InfoTip;
pub use text::{Hint, LabeledValue, SectionTitle, Title};
pub use waveform::Waveform;
