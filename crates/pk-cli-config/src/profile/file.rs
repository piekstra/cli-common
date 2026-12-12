//! How [`Profiles`] reads and writes as JSON, and the key that keeps an
//! older release from reading a config it would misread.
//!
//! A release before storage names takes a profile's name for its storage
//! name. Once a profile is renamed those differ, and it could open another
//! account's sign-in; storing a setting, it also drops the recorded storage
//! name. Nothing in an entry can tell it so, since it ignores what it does
//! not know. Every release checks each profile's name when it reads the
//! file, though, so a key that is no name makes it stop there, with the key
//! in its error and the file as it was.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::fmt;

use serde::de::{MapAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

use super::{ProfileName, Profiles};

/// The key written first among a config file's profiles while any of them
/// records a storage name, and gone with the last one that does. Its text
/// is what an older release prints. Reading skips it, and only
/// [`ConfigStore`](crate::ConfigStore) writes it: it is in no list, count or
/// comparison, and not in a config serialised to be shown.
pub const NEWER_KEY: &str = "this file was written by a newer version of this program; \
                             update this copy of the program to use it";

thread_local! {
    static FOR_FILE: Cell<bool> = const { Cell::new(false) };
}

/// Run `encode` with [`NEWER_KEY`] written where a file needs it.
pub(crate) fn for_file<R>(encode: impl FnOnce() -> R) -> R {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            FOR_FILE.set(self.0);
        }
    }
    let _restore = Restore(FOR_FILE.replace(true));
    encode()
}

impl Serialize for Profiles {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let newer = FOR_FILE.get() && self.records_storage();
        let mut map = s.serialize_map(Some(self.0.len() + usize::from(newer)))?;
        if newer {
            map.serialize_entry(NEWER_KEY, &Map::new())?;
        }
        for (name, entry) in &self.0 {
            map.serialize_entry(name, entry)?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for Profiles {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Read;
        impl<'de> Visitor<'de> for Read {
            type Value = Profiles;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object of profiles")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Profiles, A::Error> {
                let mut profiles = BTreeMap::new();
                while let Some(key) = map.next_key::<String>()? {
                    if key == NEWER_KEY {
                        map.next_value::<serde::de::IgnoredAny>()?;
                        continue;
                    }
                    let name = ProfileName::parse(&key)
                        .map_err(|e| serde::de::Error::custom(e.to_string()))?;
                    profiles.insert(name, map.next_value::<Map<String, Value>>()?);
                }
                Ok(Profiles(profiles))
            }
        }
        d.deserialize_map(Read)
    }
}
