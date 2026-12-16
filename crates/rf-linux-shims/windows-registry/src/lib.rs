//! Linux stand-in for the `windows-registry` crate: reading the registry finds nothing.
#![cfg(target_os = "linux")]
#![allow(dead_code, unused_variables)]

#[derive(Debug)]
pub struct Error;

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("registry not available on Linux")
    }
}
impl std::error::Error for Error {}

type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Copy)]
pub struct Key;

pub const CURRENT_USER: Key = Key;
pub const LOCAL_MACHINE: Key = Key;
pub struct Options;

impl Key {
    pub fn open(&self, _path: impl AsRef<str>) -> Result<Key> {
        Err(Error)
    }
    pub fn create(&self, _path: impl AsRef<str>) -> Result<Key> {
        Err(Error)
    }
    pub fn options(&self) -> Options {
        Options
    }
    pub fn keys(&self) -> Result<std::vec::IntoIter<String>> {
        Err(Error)
    }
    pub fn get_string(&self, _name: &str) -> Result<String> {
        Err(Error)
    }
    pub fn get_u32(&self, _name: &str) -> Result<u32> {
        Err(Error)
    }
    pub fn set_string(&self, _name: &str, _value: &str) -> Result<()> {
        Err(Error)
    }
    pub fn remove_tree(&self, _name: &str) -> Result<()> {
        Err(Error)
    }
}

impl Options {
    pub fn read(self) -> Self {
        self
    }
    pub fn write(self) -> Self {
        self
    }
    pub fn open(self, _path: impl AsRef<str>) -> Result<Key> {
        Err(Error)
    }
}
