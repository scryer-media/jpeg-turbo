/*
 * Copyright (c) 2023.
 *
 * This software is free software;
 *
 * You can redistribute it or modify it under terms of the MIT, Apache License or Zlib license
 */

//! Logging macros that check their arguments and print nothing

macro_rules! __log {
    ($($arg:tt)+) => {{
        let _ = ::core::format_args!($($arg)+);
    }};
}

pub(crate) use __log as debug;
pub(crate) use __log as error;
pub(crate) use __log as trace;
pub(crate) use __log as warn;
