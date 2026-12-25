/*
 * Copyright (c) 2023.
 *
 * This software is free software;
 *
 * You can redistribute it or modify it under terms of the MIT, Apache License or Zlib license
 */

//! Reading bytes from a stream or from memory
pub use cursor::ZCursor;
pub(crate) use reader::ZReader;
pub use reader::{ZByteIoError, ZSeekFrom};
pub use traits::ZByteReaderTrait;

mod cursor;
mod reader;
mod std_readers;
mod traits;
