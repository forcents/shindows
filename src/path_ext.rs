

use std::path::{Path, PathBuf};

/// Extension trait for normalizing filesystem paths into their most compatible format.
///
/// - **Windows:** Converts verbatim paths (`\\?\C:\...`) to standard DOS-compatible paths
///   (`C:\...`) when safe to do so.
/// - **Unix (Linux, macOS):** Acts as a zero-cost no-op.
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// # pub trait PathExt { fn simplify(&self) -> &Path; }
/// # impl PathExt for Path { fn simplify(&self) -> &Path { self } }
///
/// let path = Path::new("/usr/local/bin");
/// assert_eq!(path.simplify(), Path::new("/usr/local/bin"));
/// ```
pub trait PathExt {
    /// Attempts to simplify the path. Returns `None` if simplification is unsafe,
    /// unsupported, or the path is already simplified.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use std::path::Path;
    /// use shindows::PathExt;
    ///
    /// #[cfg(windows)]
    /// {
    ///     assert_eq!(
    ///         Path::new(r"\\?\C:\Windows").try_simplify(),
    ///         Some(Path::new(r"C:\Windows"))
    ///     );
    ///     assert_eq!(Path::new(r"\\?\C:\COM¹").try_simplify(), None);
    /// }
    /// ```
    fn try_simplify(&self) -> Option<&Path>;

    /// Simplifies the path if possible, or returns the original path unchanged.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use std::path::Path;
    /// use shindows::PathExt;
    ///
    /// #[cfg(windows)]
    /// {
    ///     assert_eq!(Path::new(r"\\?\C:\(\foo\bar\)").simplify(), Path::new(r"C:\(\foo\bar\)"));
    ///     assert_eq!(Path::new(r"\\?\C:\NUL.txt").simplify(), Path::new(r"\\?\C:\NUL.txt"));
    /// }
    /// ```
    #[inline]
    fn simplify(&self) -> &Path {
        self.try_simplify().unwrap_or_else(|| self.as_path())
    }

    /// Simplifies the path and returns an owned `PathBuf`.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use std::path::{Path, PathBuf};
    /// use shindows::PathExt;
    ///
    /// let buf: PathBuf = Path::new("foo/bar").to_simplified_buf();
    /// assert_eq!(buf, PathBuf::from("foo/bar"));
    /// ```
    #[inline]
    fn to_simplified_buf(&self) -> PathBuf {
        self.simplify().to_path_buf()
    }

    /// Returns `true` if the path is relative or starts with a standard drive prefix (`C:`).
    /// Always returns `true` on non-Windows platforms.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use std::path::Path;
    /// use shindows::PathExt;
    ///
    /// assert!(Path::new("relative/path").is_simplified());
    ///
    /// #[cfg(windows)]
    /// {
    ///     assert!(Path::new(r"C:\Windows").is_simplified());
    ///     assert!(!Path::new(r"\\?\C:\Windows").is_simplified());
    /// }
    /// ```
    fn is_simplified(&self) -> bool;

    #[doc(hidden)]
    fn as_path(&self) -> &Path;
}

impl PathExt for Path {
    #[inline]
    fn as_path(&self) -> &Path {
        self
    }

    #[inline]
    fn try_simplify(&self) -> Option<&Path> {
        #[cfg(windows)]
        return win::VerbatimPath::new(self)?.simplify();

        #[cfg(not(windows))]
        None
    }

    #[inline]
    fn is_simplified(&self) -> bool {
        #[cfg(windows)]
        return win::is_simplified(self);

        #[cfg(not(windows))]
        true
    }
}

impl PathExt for PathBuf {
    #[inline]
    fn as_path(&self) -> &Path {
        self.as_path()
    }

    #[inline]
    fn try_simplify(&self) -> Option<&Path> {
        self.as_path().try_simplify()
    }

    #[inline]
    fn is_simplified(&self) -> bool {
        self.as_path().is_simplified()
    }
}

#[cfg(windows)]
pub(crate) mod win {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Component, Path, Prefix};

    const MAX_PATH_LEN: usize = 260;
    const MAX_SEGMENT_LEN: usize = 255;

    const RESERVED_DEVICES: [&[u8]; 28] = [
        b"AUX", b"NUL", b"PRN", b"CON",
        b"COM1", b"COM2", b"COM3", b"COM4", b"COM5", b"COM6", b"COM7", b"COM8", b"COM9",
        "COM¹".as_bytes(), "COM²".as_bytes(), "COM³".as_bytes(),
        b"LPT1", b"LPT2", b"LPT3", b"LPT4", b"LPT5", b"LPT6", b"LPT7", b"LPT8", b"LPT9",
        "LPT¹".as_bytes(), "LPT²".as_bytes(), "LPT³".as_bytes(),
    ];

    #[inline]
    pub fn is_simplified(path: &Path) -> bool {
        match path.components().next() {
            Some(Component::Prefix(prefix)) => matches!(prefix.kind(), Prefix::Disk(..)),
            _ => true,
        }
    }

    /// Represents a validated `\\?\<Drive>:\...` path candidate for simplification.
    pub struct VerbatimPath<'a> {
        stripped: &'a Path,
        components: std::path::Components<'a>,
    }

    impl<'a> VerbatimPath<'a> {
        pub fn new(path: &'a Path) -> Option<Self> {
            // Fast-path check on raw WTF-8 bytes before parsing components
            if !path.as_os_str().as_encoded_bytes().starts_with(b"\\\\?\\") {
                return None;
            }

            let mut components = path.components();
            match components.next() {
                Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::VerbatimDisk(..)) => {}
                _ => return None,
            }

            Some(Self {
                stripped: components.as_path(),
                components,
            })
        }

        pub fn simplify(self) -> Option<&'a Path> {
            for component in self.components {
                match component {
                    Component::RootDir => {}
                    Component::Normal(raw_name) => {
                        let segment = Segment(raw_name);
                        if !segment.is_valid() || segment.is_reserved_device() {
                            return None;
                        }
                    }
                    // `.` and `..` have literal meaning in verbatim paths and cannot be stripped
                    _ => return None,
                }
            }

            if self.exceeds_max_path() {
                return None;
            }

            Some(self.stripped)
        }

        #[inline]
        fn exceeds_max_path(&self) -> bool {
            let os_str = self.stripped.as_os_str();
            os_str.len() > MAX_PATH_LEN && utf16_len(os_str) > MAX_PATH_LEN
        }
    }

    /// A single path segment (file or directory name) checked against Win32 naming rules.
    struct Segment<'a>(&'a OsStr);

    impl Segment<'_> {
        fn is_valid(&self) -> bool {
            if self.0.len() > MAX_SEGMENT_LEN && utf16_len(self.0) > MAX_SEGMENT_LEN {
                return false;
            }

            let bytes = self.0.as_encoded_bytes();
            let has_invalid_chars = bytes.iter().any(|&b| Self::is_forbidden_byte(b));
            let has_trailing_junk = matches!(bytes.last(), Some(b' ' | b'.'));

            !bytes.is_empty() && !has_invalid_chars && !has_trailing_junk
        }

        fn is_reserved_device(&self) -> bool {
            let bytes = self.0.as_encoded_bytes();

            // Win32 ignores extensions and trailing spaces before the first dot (e.g. `CON .txt`)
            let stem = bytes.split(|&b| b == b'.').next().unwrap_or(b"");
            let trimmed = trim_ascii_spaces_end(stem);

            if !(3..=5).contains(&trimmed.len()) {
                return false;
            }

            RESERVED_DEVICES
                .iter()
                .any(|&device| trimmed.eq_ignore_ascii_case(device))
        }

        #[inline]
        const fn is_forbidden_byte(b: u8) -> bool {
            matches!(
                b,
                0..=31 | b'<' | b'>' | b':' | b'"' | b'/' | b'\\' | b'|' | b'?' | b'*'
            )
        }
    }

    #[inline]
    pub fn utf16_len(s: &OsStr) -> usize {
        s.encode_wide().count()
    }

    #[inline]
    fn trim_ascii_spaces_end(bytes: &[u8]) -> &[u8] {
        match bytes.iter().rposition(|&b| b != b' ') {
            Some(last_non_space) => &bytes[..=last_non_space],
            None => b"",
        }
    }
}

#[cfg(test)]
mod test {
    use std::path::{Path, PathBuf};
    use crate::path_ext::PathExt;

    #[test]
    fn cross_platform_basics() {
        let rel = Path::new("foo/bar/baz.txt");
        assert!(rel.is_simplified());
        assert_eq!(rel.try_simplify(), None);
        assert_eq!(rel.simplify(), rel);
        assert_eq!(rel.to_simplified_buf(), PathBuf::from("foo/bar/baz.txt"));

        let buf = PathBuf::from("another/path");
        assert!(buf.is_simplified());
        assert_eq!(buf.simplify(), Path::new("another/path"));
    }

    #[test]
    #[cfg(not(windows))]
    fn unix_is_noop() {
        // On Unix, backslashes are valid filename characters, not UNC prefixes
        let weird_unix = Path::new(r"\\?\C:\Windows");
        assert!(weird_unix.is_simplified());
        assert_eq!(weird_unix.try_simplify(), None);
        assert_eq!(weird_unix.simplify(), weird_unix);
    }

    #[test]
    #[cfg(windows)]
    fn win_valid_simplifications() {
        assert_eq!(
            Path::new(r"\\?\C:\Windows\System32").simplify(),
            Path::new(r"C:\Windows\System32")
        );
        assert_eq!(
            Path::new(r"\\?\d:\my folder\file.tar.gz").simplify(),
            Path::new(r"d:\my folder\file.tar.gz")
        );
        // Leading dots and spaces are allowed in Win32
        assert_eq!(
            Path::new(r"\\?\C:\.gitignore\ leading_space").simplify(),
            Path::new(r"C:\.gitignore\ leading_space")
        );
        // Unicode & emojis
        assert_eq!(
            Path::new(r"\\?\C:\папка\😀\файл.txt").simplify(),
            Path::new(r"C:\папка\😀\файл.txt")
        );
    }

    #[test]
    #[cfg(windows)]
    fn win_is_simplified_check() {
        assert!(Path::new(r"C:\Windows").is_simplified());
        assert!(Path::new(r"C:relative_on_drive").is_simplified());
        assert!(Path::new(r"relative\path").is_simplified());

        assert!(!Path::new(r"\\?\C:\Windows").is_simplified());
        assert!(!Path::new(r"\\?\UNC\server\share").is_simplified());
        assert!(!Path::new(r"\\.\PhysicalDrive0").is_simplified());
        assert!(!Path::new(r"\\server\share").is_simplified());
    }

    #[test]
    #[cfg(windows)]
    fn win_reserved_devices() {
        let blocked = [
            r"\\?\C:\CON",
            r"\\?\C:\con",
            r"\\?\C:\nul.txt",
            r"\\?\C:\NUL.tar.gz",
            r"\\?\C:\COM1",
            r"\\?\C:\COM9.log",
            r"\\?\C:\LPT1",
            r"\\?\C:\COM¹",
            r"\\?\C:\com².txt",
            r"\\?\C:\COM³",
            r"\\?\C:\LPT¹",
            r"\\?\C:\lpt² .bin",
            r"\\?\C:\LPT³",
            r"\\?\C:\AUX   .txt",
            r"\\?\C:\PRN..\file.txt",
        ];

        for path_str in blocked {
            let p = Path::new(path_str);
            assert_eq!(p.try_simplify(), None, "Should NOT simplify: {path_str}");
            assert_eq!(p.simplify(), p);
        }

        // Valid lookalikes that MUST simplify
        let allowed = [
            r"\\?\C:\COM0",
            r"\\?\C:\COM10",
            r"\\?\C:\LPT0",
            r"\\?\C:\ CON",  // Leading space prevents device match
            r"\\?\C:\.CON",  // Leading dot prevents device match
            r"\\?\C:\my.CON",
        ];

        for path_str in allowed {
            let p = Path::new(path_str);
            assert!(p.try_simplify().is_some(), "Should simplify: {path_str}");
        }
    }

    #[test]
    #[cfg(windows)]
    fn win_trailing_junk_and_forbidden_chars() {
        let invalid = [
            r"\\?\C:\trailing_space ",
            r"\\?\C:\trailing_dot.",
            r"\\?\C:\dir \file.txt",
            r"\\?\C:\dir.\file.txt",
            r"\\?\C:\file.txt:ads_stream",
            r"\\?\C:\bad<char",
            r"\\?\C:\bad>char",
            r"\\?\C:\bad|pipe",
            r"\\?\C:\bad?mark",
            r"\\?\C:\bad*star",
            "\\\\?\\C:\\null\0byte",
            "\\\\?\\C:\\ctrl\x1fchar",
        ];

        for path_str in invalid {
            let p = Path::new(path_str);
            assert_eq!(p.try_simplify(), None, "Should NOT simplify: {path_str}");
        }
    }

    #[test]
    #[cfg(windows)]
    fn win_literal_dots_and_special_prefixes() {
        // `.` and `..` are literal directory names in verbatim paths
        assert_eq!(Path::new(r"\\?\C:\foo\.\bar").try_simplify(), None);
        assert_eq!(Path::new(r"\\?\C:\foo\..\bar").try_simplify(), None);

        // Other prefixes must stay intact
        assert_eq!(Path::new(r"\\?\UNC\server\share\file").try_simplify(), None);
        assert_eq!(Path::new(r"\\.\C:\not_a_file").try_simplify(), None);
        assert_eq!(Path::new(r"\\?\GLOBALROOT\Device\HarddiskVolume1").try_simplify(), None);
        assert_eq!(Path::new(r"\\?\c:relative_drive").try_simplify(), None);
    }

    #[test]
    #[cfg(windows)]
    fn win_max_path_and_utf16_limits() {
        // 3-byte UTF-8 char ('€') = 1 UTF-16 code unit.
        // 255 chars = 765 UTF-8 bytes, but fits within 255 UTF-16 units!
        let max_segment = "€".repeat(255);
        let ok_segment_path = PathBuf::from(format!(r"\\?\C:\{max_segment}"));
        assert!(ok_segment_path.try_simplify().is_some());

        // 256 UTF-16 units exceeds single segment limit (255)
        let too_long_segment = "€".repeat(256);
        let bad_segment_path = PathBuf::from(format!(r"\\?\C:\{too_long_segment}"));
        assert_eq!(bad_segment_path.try_simplify(), None);

        // Total path limit: `C:\` (3) + `a` * 257 = 260 UTF-16 units (allowed)
        let exact_max_path = PathBuf::from(format!(r"\\?\C:\{}\{}", "a".repeat(128), "b".repeat(128)));
        assert!(exact_max_path.try_simplify().is_some());

        // 261 UTF-16 units -> exceeds MAX_PATH
        let over_max_path = PathBuf::from(format!(r"\\?\C:\{}\{}", "a".repeat(129), "b".repeat(128)));
        assert_eq!(over_max_path.try_simplify(), None);

        // Surrogate pair emoji ('😀') = 2 UTF-16 units.
        // `C:\` (3) + 128 emojis (256) + `a` (1) = 260 UTF-16 units -> OK
        let emoji_ok = PathBuf::from(format!(r"\\?\C:\{}a", "😀".repeat(128)));
        assert!(emoji_ok.try_simplify().is_some());

        // `C:\` (3) + 129 emojis (258) = 261 UTF-16 units -> Exceeds MAX_PATH
        let emoji_too_long = PathBuf::from(format!(r"\\?\C:\{}", "😀".repeat(129)));
        assert_eq!(emoji_too_long.try_simplify(), None);
    }

    #[test]
    #[cfg(windows)]
    fn win_unpaired_utf16_surrogates() {
        use std::ffi::OsString;
        use std::os::windows::ffi::OsStringExt;

        // Construct `\\?\C:\foo\<0xD800>` (unpaired high surrogate, invalid UTF-16/UTF-8)
        let mut wide: Vec<u16> = r"\\?\C:\foo\".encode_utf16().collect();
        wide.push(0xD800);
        let weird_path = PathBuf::from(OsString::from_wide(&wide));

        let mut expected_wide: Vec<u16> = r"C:\foo\".encode_utf16().collect();
        expected_wide.push(0xD800);
        let expected_path = PathBuf::from(OsString::from_wide(&expected_wide));

        // Must successfully simplify without failing on invalid UTF-8
        assert_eq!(weird_path.simplify(), expected_path.as_path());
    }
}
