//! libjpeg-turbo, through the TurboJPEG library of a build of it.
//!
//! The library is opened when a tool runs. TurboJPEG rather than the libjpeg
//! interface, because libjpeg reports a fatal error by a jump out of the call,
//! which must not cross Rust code, and because its structures would have to be
//! repeated here. The few numbers below are the interface of version 3.

use std::{
    env,
    ffi::{CStr, CString, c_char, c_int, c_void},
    path::{Path, PathBuf},
    ptr,
};

use crate::{Color, Picture, samples_of};

/// Names the build folder of libjpeg-turbo.
pub const VARIABLE: &str = "JPEG_TURBO_REFERENCE";

/// More pixels are not decoded, so that a damaged header does not cost
/// gigabytes.
pub const MOST_PIXELS: usize = 64_000_000;

unsafe extern "C" {
    fn dlopen(name: *const c_char, mode: c_int) -> *mut c_void;
    fn dlsym(library: *mut c_void, name: *const c_char) -> *mut c_void;
    fn dlerror() -> *mut c_char;
}

const RTLD_NOW: c_int = 2;

const INIT_COMPRESS: c_int = 0;
const INIT_DECOMPRESS: c_int = 1;

const STOP_ON_WARNING: c_int = 0;
const QUALITY: c_int = 3;
const SUBSAMPLING: c_int = 4;
const WIDTH: c_int = 5;
const HEIGHT: c_int = 6;
const COLORSPACE: c_int = 8;
const PROGRESSIVE: c_int = 12;

pub const SUBSAMPLING_444: c_int = 0;
pub const SUBSAMPLING_420: c_int = 2;
pub const COLORSPACE_YCBCR: c_int = 1;
pub const COLORSPACE_CMYK: c_int = 3;
pub const COLORSPACE_YCCK: c_int = 4;

type Handle = *mut c_void;

/// The functions of the library, which stays open until the program ends.
#[derive(Clone, Copy)]
pub struct Library {
    init: unsafe extern "C" fn(c_int) -> Handle,
    destroy: unsafe extern "C" fn(Handle),
    error: unsafe extern "C" fn(Handle) -> *mut c_char,
    set: unsafe extern "C" fn(Handle, c_int, c_int) -> c_int,
    get: unsafe extern "C" fn(Handle, c_int) -> c_int,
    free: unsafe extern "C" fn(*mut c_void),
    header: unsafe extern "C" fn(Handle, *const u8, usize) -> c_int,
    decompress: unsafe extern "C" fn(Handle, *const u8, usize, *mut u8, c_int, c_int) -> c_int,
    compress: unsafe extern "C" fn(
        Handle,
        *const u8,
        c_int,
        c_int,
        c_int,
        c_int,
        *mut *mut u8,
        *mut usize,
    ) -> c_int,
}

/// What the library makes of a file.
pub enum Decoded {
    /// The file is intact.
    Clean(Picture),
    /// The library warned, and made a whole picture nevertheless.
    Damaged(Picture, String),
    Refused(String),
    /// More than [`MOST_PIXELS`].
    TooLarge,
}

/// The build folder [`VARIABLE`] names.
pub fn folder() -> Result<PathBuf, String> {
    env::var_os(VARIABLE)
        .map(PathBuf::from)
        .ok_or_else(|| format!("{VARIABLE} is not set; it names a build folder of libjpeg-turbo"))
}

impl Library {
    /// Opens the library in the folder [`VARIABLE`] names.
    pub fn from_environment() -> Result<Self, String> {
        let name = if cfg!(target_vendor = "apple") {
            "libturbojpeg.dylib"
        } else {
            "libturbojpeg.so"
        };
        Self::open(&folder()?.join(name))
    }

    pub fn open(path: &Path) -> Result<Self, String> {
        let name = CString::new(path.as_os_str().as_encoded_bytes())
            .map_err(|_| "a zero byte in the path of the library".to_owned())?;
        // SAFETY: `name` is a C string that outlives the call. The file is the
        // TurboJPEG library its user named, and that library runs no code of
        // its own when it is opened.
        let library = unsafe { dlopen(name.as_ptr(), RTLD_NOW) };
        if library.is_null() {
            return Err(last_error());
        }
        /// Looks up one function.
        macro_rules! function {
            ($name:literal) => {{
                // SAFETY: `library` is open and the name is a C string.
                let function = unsafe { dlsym(library, $name.as_ptr()) };
                if function.is_null() {
                    return Err(last_error());
                }
                // SAFETY: not null, and the field it goes to has the type
                // `turbojpeg.h` declares for the function of this name, which
                // the version 3 interface does not change.
                unsafe { std::mem::transmute(function) }
            }};
        }
        Ok(Self {
            init: function!(c"tj3Init"),
            destroy: function!(c"tj3Destroy"),
            error: function!(c"tj3GetErrorStr"),
            set: function!(c"tj3Set"),
            get: function!(c"tj3Get"),
            free: function!(c"tj3Free"),
            header: function!(c"tj3DecompressHeader"),
            decompress: function!(c"tj3Decompress8"),
            compress: function!(c"tj3Compress8"),
        })
    }

    /// Decodes with the library's defaults, and says whether it warned.
    pub fn decode(&self, file: &[u8], color: Color) -> Decoded {
        let size = match self.size(file) {
            Ok(size) => size,
            Err(error) => return Decoded::Refused(error),
        };
        let (width, height) = size;
        let Ok(length) = samples_of(width, height, color) else {
            return Decoded::TooLarge;
        };
        let picture = |samples| Picture {
            width,
            height,
            color,
            samples,
        };
        let mut samples = vec![0; length];
        if self
            .decode_into(file, color, size, &mut samples, true)
            .is_ok()
        {
            return Decoded::Clean(picture(samples));
        }
        // A warning or a fatal error. The library does not tell a fatal error
        // that followed a warning from the warning, but it writes every sample
        // only without one: what it left alone differs between two fills.
        samples.fill(0);
        let Err(error) = self.decode_into(file, color, size, &mut samples, false) else {
            return Decoded::Clean(picture(samples));
        };
        let mut again = vec![0xFF; samples.len()];
        let _ = self.decode_into(file, color, size, &mut again, false);
        if again == samples {
            Decoded::Damaged(picture(samples), error)
        } else {
            Decoded::Refused(error)
        }
    }

    /// Reads the width and height.
    pub fn size(&self, file: &[u8]) -> Result<(usize, usize), String> {
        let instance = self.instance(INIT_DECOMPRESS)?;
        // SAFETY: the handle is live and `file` is readable for its length.
        let status = unsafe { (self.header)(instance.handle, file.as_ptr(), file.len()) };
        // The status is also not 0 after a mere warning. The size is -1 until a
        // header was read.
        match (instance.get(WIDTH), instance.get(HEIGHT)) {
            (width @ 1.., height @ 1..) => Ok((width as usize, height as usize)),
            _ if status != 0 => Err(instance.error()),
            _ => Err("no picture in the file".into()),
        }
    }

    /// Decodes into a buffer that is there already. `size` is what
    /// [`Library::size`] gave for this file.
    pub fn decode_into(
        &self,
        file: &[u8],
        color: Color,
        size: (usize, usize),
        samples: &mut [u8],
        stop_on_warning: bool,
    ) -> Result<(), String> {
        let instance = self.instance(INIT_DECOMPRESS)?;
        instance.set(STOP_ON_WARNING, c_int::from(stop_on_warning))?;
        // SAFETY: as in `size`.
        unsafe { (self.header)(instance.handle, file.as_ptr(), file.len()) };
        let (width, height) = (instance.get(WIDTH), instance.get(HEIGHT));
        if (width as usize, height as usize) != size {
            // A warning stopped the header, or it is another file.
            return Err(instance.error());
        }
        assert_eq!(samples.len(), size.0 * size.1 * color.channels());
        // SAFETY: the handle is live, `file` is readable for its length, and
        // `samples` has room for as many rows of tightly packed pixels as the
        // frame has, which is what the library writes: the header it reads here
        // is the one it took the size from above.
        let status = unsafe {
            (self.decompress)(
                instance.handle,
                file.as_ptr(),
                file.len(),
                samples.as_mut_ptr(),
                0,
                pixel_format(color),
            )
        };
        if status == 0 {
            Ok(())
        } else {
            Err(instance.error())
        }
    }

    /// Encodes with the library, for what `cjpeg` has no switch for.
    pub fn encode(
        &self,
        picture: &Picture,
        colorspace: c_int,
        subsampling: c_int,
        quality: c_int,
        progressive: bool,
    ) -> Result<Vec<u8>, String> {
        let instance = self.instance(INIT_COMPRESS)?;
        instance.set(QUALITY, quality)?;
        instance.set(SUBSAMPLING, subsampling)?;
        instance.set(COLORSPACE, colorspace)?;
        instance.set(PROGRESSIVE, c_int::from(progressive))?;
        assert_eq!(
            picture.samples.len(),
            picture.width * picture.height * picture.color.channels()
        );
        let (mut data, mut length) = (ptr::null_mut(), 0);
        // SAFETY: the samples are readable for the size passed along, and the
        // library allocates the output, because `data` is null.
        let status = unsafe {
            (self.compress)(
                instance.handle,
                picture.samples.as_ptr(),
                picture.width as c_int,
                0,
                picture.height as c_int,
                pixel_format(picture.color),
                &mut data,
                &mut length,
            )
        };
        let result = if status == 0 {
            // SAFETY: the library succeeded, so `data` holds `length` bytes.
            Ok(unsafe { std::slice::from_raw_parts(data, length) }.to_vec())
        } else {
            Err(instance.error())
        };
        // SAFETY: allocated by the library, or null, and not used again.
        unsafe { (self.free)(data.cast()) };
        result
    }

    fn instance(&self, kind: c_int) -> Result<Instance<'_>, String> {
        // SAFETY: takes a number.
        let handle = unsafe { (self.init)(kind) };
        if handle.is_null() {
            return Err("the library gave no instance".into());
        }
        Ok(Instance {
            library: self,
            handle,
        })
    }
}

const fn pixel_format(color: Color) -> c_int {
    match color {
        Color::Rgb => 0,
        Color::Grey => 6,
        Color::Cmyk => 11,
    }
}

struct Instance<'a> {
    library: &'a Library,
    handle: Handle,
}

impl Instance<'_> {
    fn set(&self, parameter: c_int, value: c_int) -> Result<(), String> {
        // SAFETY: the handle is live.
        match unsafe { (self.library.set)(self.handle, parameter, value) } {
            0 => Ok(()),
            _ => Err(self.error()),
        }
    }

    fn get(&self, parameter: c_int) -> c_int {
        // SAFETY: the handle is live.
        unsafe { (self.library.get)(self.handle, parameter) }
    }

    fn error(&self) -> String {
        // SAFETY: the handle is live; the library answers with a C string in
        // the instance, which is copied before the next call.
        let message = unsafe { CStr::from_ptr((self.library.error)(self.handle)) };
        message.to_string_lossy().replace(['\n', '\t'], " ")
    }
}

impl Drop for Instance<'_> {
    fn drop(&mut self) {
        // SAFETY: the handle is live and not used again.
        unsafe { (self.library.destroy)(self.handle) };
    }
}

fn last_error() -> String {
    // SAFETY: takes nothing; the message is copied before another call.
    let message = unsafe { dlerror() };
    if message.is_null() {
        return "the library could not be opened".into();
    }
    // SAFETY: not null, so a C string.
    unsafe { CStr::from_ptr(message) }
        .to_string_lossy()
        .into_owned()
}
