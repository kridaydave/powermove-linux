//! The subset of libfontconfig used to list installed faces and rank fallbacks.

use crate::font::FontDesc;
use std::ffi::{CStr, CString, c_char, c_double, c_int, c_uint};
use std::ptr::{NonNull, null_mut};

#[repr(C)]
struct FcPattern {
    _private: [u8; 0],
}

#[repr(C)]
struct FcCharSet {
    _private: [u8; 0],
}

#[repr(C)]
struct FcRange {
    _private: [u8; 0],
}

#[repr(C)]
struct FcObjectSet {
    _private: [u8; 0],
}

#[repr(C)]
struct FcConfig {
    _private: [u8; 0],
}

#[repr(C)]
struct FcFontSet {
    nfont: c_int,
    sfont: c_int,
    fonts: *const *const FcPattern,
}

unsafe extern "C" {
    fn FcPatternCreate() -> *mut FcPattern;
    fn FcPatternDestroy(pattern: *mut FcPattern);
    fn FcPatternAddString(pattern: *mut FcPattern, name: *const c_char, value: *const u8) -> c_int;
    fn FcPatternAddInteger(pattern: *mut FcPattern, name: *const c_char, value: c_int) -> c_int;
    fn FcPatternAddDouble(pattern: *mut FcPattern, name: *const c_char, value: c_double) -> c_int;
    fn FcPatternAddCharSet(
        pattern: *mut FcPattern,
        name: *const c_char,
        value: *const FcCharSet,
    ) -> c_int;
    fn FcPatternGetString(
        pattern: *const FcPattern,
        name: *const c_char,
        index: c_int,
        value: *mut *const c_char,
    ) -> c_int;
    fn FcPatternGetDouble(
        pattern: *const FcPattern,
        name: *const c_char,
        index: c_int,
        value: *mut c_double,
    ) -> c_int;
    fn FcPatternGetInteger(
        pattern: *const FcPattern,
        name: *const c_char,
        index: c_int,
        value: *mut c_int,
    ) -> c_int;
    fn FcPatternGetBool(
        pattern: *const FcPattern,
        name: *const c_char,
        index: c_int,
        value: *mut c_int,
    ) -> c_int;
    fn FcPatternGetRange(
        pattern: *const FcPattern,
        name: *const c_char,
        index: c_int,
        value: *mut *const FcRange,
    ) -> c_int;
    fn FcPatternGetCharSet(
        pattern: *const FcPattern,
        name: *const c_char,
        index: c_int,
        value: *mut *const FcCharSet,
    ) -> c_int;
    fn FcRangeGetDouble(range: *const FcRange, low: *mut c_double, high: *mut c_double) -> c_int;
    fn FcCharSetCreate() -> *mut FcCharSet;
    fn FcCharSetDestroy(charset: *mut FcCharSet);
    fn FcCharSetAddChar(charset: *mut FcCharSet, ch: c_uint) -> c_int;
    fn FcCharSetHasChar(charset: *const FcCharSet, ch: c_uint) -> c_int;
    fn FcObjectSetCreate() -> *mut FcObjectSet;
    fn FcObjectSetAdd(set: *mut FcObjectSet, name: *const c_char) -> c_int;
    fn FcObjectSetDestroy(set: *mut FcObjectSet);
    fn FcConfigSubstitute(config: *mut FcConfig, pattern: *mut FcPattern, kind: c_int) -> c_int;
    fn FcDefaultSubstitute(pattern: *mut FcPattern);
    fn FcFontList(
        config: *mut FcConfig,
        pattern: *mut FcPattern,
        objects: *mut FcObjectSet,
    ) -> *mut FcFontSet;
    fn FcFontSort(
        config: *mut FcConfig,
        pattern: *mut FcPattern,
        trim: c_int,
        coverage: *mut *mut FcCharSet,
        result: *mut c_int,
    ) -> *mut FcFontSet;
    fn FcFontSetDestroy(set: *mut FcFontSet);
    fn FcWeightFromOpenTypeDouble(weight: c_double) -> c_double;
    fn FcWeightToOpenTypeDouble(weight: c_double) -> c_double;
}

const MATCH: c_int = 0; // FcResultMatch
const MATCH_PATTERN: c_int = 0; // FcMatchPattern

struct Query(NonNull<FcPattern>);

impl Query {
    fn new() -> Option<Self> {
        // SAFETY: Creates an owned, initially empty pattern.
        NonNull::new(unsafe { FcPatternCreate() }).map(Self)
    }
}

impl Drop for Query {
    fn drop(&mut self) {
        // SAFETY: This is the unique owner of the pattern.
        unsafe { FcPatternDestroy(self.0.as_ptr()) };
    }
}

pub(super) struct FontSet(NonNull<FcFontSet>);

impl FontSet {
    pub(super) fn list() -> Option<Self> {
        let query = Query::new()?;
        // SAFETY: The set is local and is destroyed after FcFontList returns.
        unsafe {
            let objects = NonNull::new(FcObjectSetCreate())?;
            for name in [
                c"family",
                c"style",
                c"file",
                c"index",
                c"weight",
                c"width",
                c"slant",
                c"postscriptname",
                c"variable",
            ] {
                if FcObjectSetAdd(objects.as_ptr(), name.as_ptr()) == 0 {
                    FcObjectSetDestroy(objects.as_ptr());
                    return None;
                }
            }
            let set = FcFontList(null_mut(), query.0.as_ptr(), objects.as_ptr());
            FcObjectSetDestroy(objects.as_ptr());
            NonNull::new(set).map(Self)
        }
    }

    pub(super) fn sort(
        family: &str,
        desc: &FontDesc,
        ch: Option<char>,
        language: Option<&str>,
    ) -> Option<Self> {
        let query = Query::new()?;
        let family = CString::new(family).ok()?;
        let language = language.map(CString::new).transpose().ok()?;
        let pattern = query.0.as_ptr();
        // SAFETY: The pattern owns its values. AddCharSet retains the charset,
        // and the sorted set is independently owned. Null selects the current
        // config and requests no combined coverage set.
        unsafe {
            if FcPatternAddString(pattern, c"family".as_ptr(), family.as_ptr().cast()) == 0
                || FcPatternAddDouble(
                    pattern,
                    c"weight".as_ptr(),
                    FcWeightFromOpenTypeDouble(f64::from(desc.weight.clamp(1.0, 1000.0))),
                ) == 0
                || FcPatternAddInteger(
                    pattern,
                    c"slant".as_ptr(),
                    if desc.italic { 100 } else { 0 },
                ) == 0
                || FcPatternAddDouble(pattern, c"pixelsize".as_ptr(), f64::from(desc.size)) == 0
            {
                return None;
            }
            if let Some(language) = language
                && FcPatternAddString(pattern, c"lang".as_ptr(), language.as_ptr().cast()) == 0
            {
                return None;
            }
            if let Some(ch) = ch {
                let charset = NonNull::new(FcCharSetCreate())?;
                let added = FcCharSetAddChar(charset.as_ptr(), ch.into()) != 0
                    && FcPatternAddCharSet(pattern, c"charset".as_ptr(), charset.as_ptr()) != 0;
                FcCharSetDestroy(charset.as_ptr());
                if !added {
                    return None;
                }
            }
            if FcConfigSubstitute(null_mut(), pattern, MATCH_PATTERN) == 0 {
                return None;
            }
            FcDefaultSubstitute(pattern);
            let mut result = MATCH;
            NonNull::new(FcFontSort(null_mut(), pattern, 0, null_mut(), &mut result)).map(Self)
        }
    }

    pub(super) fn patterns(&self) -> impl Iterator<Item = Pattern<'_>> {
        // SAFETY: Fontconfig owns the array and its patterns through this set.
        let set = unsafe { self.0.as_ref() };
        let patterns = if set.nfont > 0 {
            unsafe { std::slice::from_raw_parts(set.fonts, set.nfont as usize) }
        } else {
            &[]
        };
        patterns
            .iter()
            .map(|pattern| Pattern(unsafe { &**pattern }))
    }
}

impl Drop for FontSet {
    fn drop(&mut self) {
        // SAFETY: Both FcFontList and FcFontSort return an owned set.
        unsafe { FcFontSetDestroy(self.0.as_ptr()) };
    }
}

pub(super) struct Pattern<'a>(&'a FcPattern);

impl Pattern<'_> {
    pub(super) fn string(&self, name: &CStr, index: i32) -> Option<&CStr> {
        let mut value = std::ptr::null();
        // SAFETY: On a match, value is a C string owned by the pattern.
        (unsafe { FcPatternGetString(self.0, name.as_ptr(), index, &mut value) } == MATCH)
            .then(|| unsafe { CStr::from_ptr(value) })
    }

    pub(super) fn integer(&self, name: &CStr) -> Option<i32> {
        let mut value = 0;
        // SAFETY: The pattern is borrowed and value is an initialized out-parameter.
        (unsafe { FcPatternGetInteger(self.0, name.as_ptr(), 0, &mut value) } == MATCH)
            .then_some(value)
    }

    pub(super) fn flag(&self, name: &CStr) -> bool {
        let mut value = 0;
        // SAFETY: As in integer(), with FcBool represented by c_int.
        (unsafe { FcPatternGetBool(self.0, name.as_ptr(), 0, &mut value) } == MATCH) && value != 0
    }

    pub(super) fn range(&self, name: &CStr) -> Option<(f32, f32)> {
        let mut value = 0.0;
        let mut range = std::ptr::null();
        // SAFETY: A matched range lives as long as the pattern.
        unsafe {
            if FcPatternGetDouble(self.0, name.as_ptr(), 0, &mut value) == MATCH {
                return Some((value as f32, value as f32));
            }
            let (mut low, mut high) = (0.0, 0.0);
            (FcPatternGetRange(self.0, name.as_ptr(), 0, &mut range) == MATCH
                && FcRangeGetDouble(range, &mut low, &mut high) != 0)
                .then_some((low as f32, high as f32))
        }
    }

    pub(super) fn covers(&self, ch: char) -> bool {
        let mut charset = std::ptr::null();
        // SAFETY: A matched charset lives as long as the pattern.
        unsafe {
            FcPatternGetCharSet(self.0, c"charset".as_ptr(), 0, &mut charset) == MATCH
                && FcCharSetHasChar(charset, ch.into()) != 0
        }
    }
}

pub(super) fn css_weight(weight: f32) -> f32 {
    // SAFETY: Pure numeric conversion.
    unsafe { FcWeightToOpenTypeDouble(f64::from(weight)) as f32 }
}
