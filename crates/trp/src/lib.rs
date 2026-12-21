pub mod channels;

#[path = "cli_parsers/hook.rs"]
pub mod hook;
#[path = "cli_parsers/screen.rs"]
pub mod screen;
#[path = "cli_parsers/transcript.rs"]
pub mod transcript;

pub const SESSION_ENV: &str = "TROUPE_SESSION";
