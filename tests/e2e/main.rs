//! Runs the real binary the way a user meets it: in a terminal, beside stand-ins
//! for the programs and devices it talks to. Tests look only at the screen, the
//! files and commands that result, and what the devices receive.

mod support;

mod android;
mod cli;
mod devices;
mod install;
mod ios;
mod pane;
mod show;
mod upgrade;
mod vega;
