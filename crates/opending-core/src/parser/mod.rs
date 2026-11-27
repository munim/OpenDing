//! Zero-regex deterministic natural-language date parser, boundary-safe live
//! capture token absorber, and multi-line paste splitter.

pub mod capture;
pub mod date;
pub mod paste;

pub use capture::{
    CaptureParseResult, CaptureTokenKind, ExtractedToken, ProjectRef, TokenSpan,
    absorb_capture_tokens, finalize_capture_tokens,
};
pub use date::{ParsedWhen, parse_natural_calendar_date, parse_natural_date, parse_reminder_time};
pub use paste::split_paste_lines;
