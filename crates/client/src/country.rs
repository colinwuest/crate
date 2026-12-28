//! Countries and their flags. The pictures are from flag-icons (MIT licence, see
//! assets/flags-LICENSE.txt), drawn into one sheet in the order of countries.txt.

use acre_proto::Country;
use serde::{Deserialize, Serialize};

pub const SHEET: &[u8] = include_bytes!("../assets/flags.png");
/// Flags in a row of the sheet.
pub const COLUMNS: usize = 16;
/// Size of one flag in the sheet.
pub const FLAG: [usize; 2] = [40, 30];
const LIST: &str = include_str!("../assets/countries.txt");

/// What to show others.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "lowercase")]
pub enum Shown {
    /// The one set in Windows.
    #[default]
    Windows,
    Nothing,
    Chosen(String),
}

impl Shown {
    pub fn country(&self) -> Option<Country> {
        match self {
            Self::Windows => region(),
            Self::Nothing => None,
            Self::Chosen(code) => Country::new(code),
        }
    }
}

/// Code and name, by name.
pub fn all() -> impl Iterator<Item = (&'static str, &'static str)> {
    LIST.lines().filter_map(|l| l.split_once(' '))
}

/// Position in the sheet, and name.
pub fn find(country: Country) -> Option<(usize, &'static str)> {
    all().enumerate().find(|(_, (code, _))| Country::new(code) == Some(country)).map(|(i, (_, name))| (i, name))
}

/// The country in Windows' region settings; asked only once.
pub fn region() -> Option<Country> {
    static REGION: std::sync::OnceLock<Option<Country>> = std::sync::OnceLock::new();
    *REGION.get_or_init(ask_windows)
}

#[cfg(windows)]
fn ask_windows() -> Option<Country> {
    let mut name = [0u16; 16];
    let n = unsafe { windows_sys::Win32::Globalization::GetUserDefaultGeoName(name.as_mut_ptr(), name.len() as i32) };
    // Regions larger than a country come as numbers, which are not a country here either.
    Country::new(&String::from_utf16_lossy(name.get(..(n - 1).max(0) as usize)?)).filter(|c| find(*c).is_some())
}

#[cfg(not(windows))]
fn ask_windows() -> Option<Country> {
    None
}

/// Size and pixels of all flags.
pub fn sheet() -> Option<([usize; 2], Vec<u8>)> {
    picture(SHEET)
}

/// Size and pixels of a PNG file in RGBA.
pub fn picture(png: &[u8]) -> Option<([usize; 2], Vec<u8>)> {
    let mut reader = png::Decoder::new(std::io::Cursor::new(png)).read_info().ok()?;
    let mut pixels = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut pixels).ok()?;
    (info.color_type == png::ColorType::Rgba).then_some(([info.width as usize, info.height as usize], pixels))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_country_has_a_picture() {
        let (size, pixels) = sheet().unwrap();
        assert_eq!(size, [COLUMNS * FLAG[0], all().count().div_ceil(COLUMNS) * FLAG[1]]);
        for (code, name) in all() {
            let (i, found) = find(Country::new(code).unwrap()).unwrap();
            assert_eq!(found, name);
            // Not every flag is a rectangle, but even Nepal's fills a third of one.
            let solid = |x: usize, y: usize| pixels[(y * size[0] + x) * 4 + 3] > 200;
            let (left, top) = (i % COLUMNS * FLAG[0], i / COLUMNS * FLAG[1]);
            let covered = (0..FLAG[0] * FLAG[1]).filter(|n| solid(left + n % FLAG[0], top + n / FLAG[0])).count();
            assert!(covered * 3 > FLAG[0] * FLAG[1], "{name}: {covered}");
        }
        assert_eq!(find(Country::new("DE").unwrap()).unwrap().1, "Germany");
        assert_eq!(find(Country::new("ZZ").unwrap()), None);
    }
}
