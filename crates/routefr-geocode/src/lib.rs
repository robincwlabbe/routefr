//! Geocoding for routefr on the Base Adresse Nationale (D8, D24).
//!
//! [`read_ban`] reads the BAN in the addok format of adresse.data.gouv.fr,
//! [`Geocoder::build`] indexes it, [`Geocoder::save`] and
//! [`Geocoder::load`] store the index on disk. [`Geocoder::search`] finds
//! free-text addresses, typos included, and [`Geocoder::reverse`] the
//! house numbers nearest to a position.

pub mod ban;
pub mod file;
pub mod index;
pub mod text;

pub use ban::{DocKind, Entry, Number, ReadError, in_metropolitan_france, parse_line, read_ban};
pub use file::FormatError;
pub use index::{BuildError, Found, Geocoder, Kind, MAX_REVERSE_M, Place, Stats};
pub use text::Query;
