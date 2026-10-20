mod common;

use common::*;
use std::fs;

#[test]
fn file_names_with_spaces_and_unicode() {
    let d = repo("names");
    write(&d, "my file.txt", "spaces\n");
    write(&d, "dir with space/naïve café.md", "unicode\n");
    vault(&d, &["add", "."]).ok();
    vault(&d, &["commit", "-m", "odd names"]).ok();
    let listing = vault(&d, &["ls-tree", "-r", "HEAD"]).ok();
    assert!(listing.contains("\tmy file.txt\n") && listing.contains("\tdir with space/naïve café.md\n"), "{listing}");
    fs::remove_dir_all(d.join("dir with space")).unwrap();
    vault(&d, &["reset", "--hard"]).ok();
    assert_eq!(read(&d, "dir with space/naïve café.md"), "unicode\n");
}
