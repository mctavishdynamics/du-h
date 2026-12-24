//! A system on which no folder is synchronized: a folder never opens, so
//! that nothing below it can be read, written or taken for deleted.

use std::fs::File;
use std::io;
use std::path::Path;

use super::{Local, Scan, Stat};
use crate::sync::ignore::Ignore;

/// No value of this exists.
pub enum Root {}

impl Root {
    pub fn open(_: &Path) -> io::Result<Self> {
        let why = crate::sync::missing_here().unwrap_or_default();
        Err(io::Error::new(io::ErrorKind::Unsupported, why))
    }
    pub fn name_problem(_: &str) -> Option<&'static str> {
        None
    }
    pub fn identity(&self) -> io::Result<(Stat, String)> {
        match *self {}
    }
    pub fn look(&self, _: &str) -> io::Result<Option<Local>> {
        match *self {}
    }
    pub fn scan(&self, _: &str, _: &Ignore) -> io::Result<Scan> {
        match *self {}
    }
    pub fn unwritten(&self, _: &str) -> io::Result<bool> {
        match *self {}
    }
    pub fn replaceable(&self, _: &str) -> io::Result<bool> {
        match *self {}
    }
    pub fn digest(&self, _: &str) -> io::Result<Option<([u8; 32], Stat)>> {
        match *self {}
    }
    pub fn mkdir(&self, _: &str) -> io::Result<()> {
        match *self {}
    }
    pub fn rename(&self, _: &str, _: &str) -> io::Result<()> {
        match *self {}
    }
    pub fn exchange(&self, _: &str, _: &str) -> io::Result<()> {
        match *self {}
    }
    pub fn like(&self, _: &str, _: &str) -> io::Result<()> {
        match *self {}
    }
    pub fn part(&self, _: &str) -> io::Result<File> {
        match *self {}
    }
    pub fn drop_part(&self, _: &str) -> io::Result<()> {
        match *self {}
    }
    pub fn parts(&self) -> Vec<String> {
        match *self {}
    }
    pub fn marker(&self) -> Option<String> {
        match *self {}
    }
    pub fn mark(&self, _: &str) -> io::Result<()> {
        match *self {}
    }
    pub fn tells_case(&self) -> bool {
        match *self {}
    }
    pub fn discard(&self, _: &str, _: Option<&Path>) -> io::Result<()> {
        match *self {}
    }
}
