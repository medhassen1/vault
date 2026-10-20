//! Commit objects.
//!
//! ```text
//! tree <hex>
//! parent <hex>        (zero or more)
//! author Name <email> <unix time>
//!
//! message
//! ```

use crate::error::{Error, Result};
use crate::id::Id;
use crate::object::Kind;
use crate::store::Store;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Commit {
    pub tree: Id,
    pub parents: Vec<Id>,
    /// `Name <email>`
    pub author: String,
    pub time: i64,
    pub message: String,
}

impl Commit {
    pub fn encode(&self) -> Vec<u8> {
        let mut s = format!("tree {}\n", self.tree);
        for p in &self.parents {
            s.push_str(&format!("parent {p}\n"));
        }
        s.push_str(&format!(
            "author {} {}\n\n{}",
            self.author, self.time, self.message
        ));
        s.into_bytes()
    }

    pub fn decode(body: &[u8]) -> Result<Commit> {
        let text = std::str::from_utf8(body).map_err(|_| Error::corrupt("commit is not utf-8"))?;
        let (head, message) = text
            .split_once("\n\n")
            .ok_or_else(|| Error::corrupt("commit has no message"))?;
        let mut tree = None;
        let mut parents = Vec::new();
        let mut author = None;
        for line in head.lines() {
            let (key, value) = line
                .split_once(' ')
                .ok_or_else(|| Error::corrupt("malformed commit header"))?;
            match key {
                "tree" => tree = Some(Id::from_hex(value)?),
                "parent" => parents.push(Id::from_hex(value)?),
                "author" => {
                    let (who, time) = value
                        .rsplit_once(' ')
                        .ok_or_else(|| Error::corrupt("author line has no time"))?;
                    let time: i64 = time
                        .parse()
                        .map_err(|_| Error::corrupt("author time is not a number"))?;
                    author = Some((who.to_string(), time));
                }
                other => return Err(Error::corrupt(format!("unknown commit header {other:?}"))),
            }
        }
        let tree = tree.ok_or_else(|| Error::corrupt("commit has no tree"))?;
        let (author, time) = author.ok_or_else(|| Error::corrupt("commit has no author"))?;
        Ok(Commit {
            tree,
            parents,
            author,
            time,
            message: message.to_string(),
        })
    }

    pub fn write(&self, store: &Store) -> Result<Id> {
        store.write(Kind::Commit, &self.encode())
    }

    pub fn read(store: &Store, id: &Id) -> Result<Commit> {
        Commit::decode(&store.read_kind(id, Kind::Commit)?)
    }

    /// First line of the message.
    pub fn summary(&self) -> &str {
        self.message.lines().next().unwrap_or("")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::temp_dir;

    fn sample() -> Commit {
        Commit {
            tree: Id([1; 32]),
            parents: vec![Id([2; 32]), Id([3; 32])],
            author: "Ada Lovelace <ada@example.com>".into(),
            time: 1_700_000_000,
            message: "Add engine\n\nWith a body paragraph.\n".into(),
        }
    }

    #[test]
    fn round_trips() {
        let c = sample();
        assert_eq!(Commit::decode(&c.encode()).unwrap(), c);
        let root = Commit {
            parents: vec![],
            ..sample()
        };
        assert_eq!(Commit::decode(&root.encode()).unwrap(), root);
    }

    #[test]
    fn summary_is_first_line() {
        assert_eq!(sample().summary(), "Add engine");
        assert_eq!(
            Commit {
                message: String::new(),
                ..sample()
            }
            .summary(),
            ""
        );
    }

    #[test]
    fn rejects_malformed_commits() {
        assert!(Commit::decode(b"no blank line").is_err());
        assert!(Commit::decode(b"author A <a> 1\n\nmsg").is_err());
        let c = String::from_utf8(sample().encode()).unwrap();
        assert!(Commit::decode(c.replace("author", "writer").as_bytes()).is_err());
        assert!(Commit::decode(c.replace("1700000000", "soon").as_bytes()).is_err());
        assert!(Commit::decode(&[0xff, 0xfe, b'\n', b'\n']).is_err());
    }

    #[test]
    fn store_round_trip_and_kind_check() {
        let store = Store::new(temp_dir("commit-store").join("objects"));
        let id = sample().write(&store).unwrap();
        assert_eq!(Commit::read(&store, &id).unwrap(), sample());
        let blob = store.write(Kind::Blob, b"x").unwrap();
        assert!(Commit::read(&store, &blob).is_err());
    }
}
