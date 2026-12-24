//! Suggestions, "Add to dictionary" and automatic corrections through the
//! Windows spell checker. The editor's red underlines come from the same
//! checker (RichEdit's own spell checking), so words added here stop being
//! underlined there too.
use std::cell::RefCell;
use windows::Win32::Globalization::*;
use windows::Win32::System::Com::*;
use windows::Win32::Foundation::S_OK;
use windows::core::*;

pub struct Checker(ISpellChecker);

thread_local! {
    static CHECKER: RefCell<Option<Option<std::rc::Rc<Checker>>>> = const { RefCell::new(None) };
}

/// The checker for the user's language, or English; None when Windows has none.
pub fn checker() -> Option<std::rc::Rc<Checker>> {
    CHECKER.with(|c| c.borrow_mut().get_or_insert_with(|| make().map(std::rc::Rc::new)).clone())
}

fn make() -> Option<Checker> {
    unsafe {
        let f: ISpellCheckerFactory = CoCreateInstance(&SpellCheckerFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let mut buf = [0u16; 85];
        let n = GetUserDefaultLocaleName(&mut buf);
        let mine = String::from_utf16_lossy(&buf[..(n.max(1) - 1) as usize]);
        for lang in [mine.as_str(), "en-US"] {
            let l = HSTRING::from(lang);
            if f.IsSupported(&l).is_ok_and(|b| b.as_bool())
                && let Ok(c) = f.CreateSpellChecker(&l)
            {
                return Some(Checker(c));
            }
        }
        None
    }
}

impl Checker {
    fn first_error(&self, word: &str) -> Option<ISpellingError> {
        unsafe {
            let e = self.0.Check(&HSTRING::from(word)).ok()?;
            let mut err = None;
            (e.Next(&mut err) == S_OK).then_some(err).flatten()
        }
    }
    pub fn is_wrong(&self, word: &str) -> bool {
        self.first_error(word).is_some()
    }
    pub fn suggest(&self, word: &str) -> Vec<String> {
        let mut v = vec![];
        unsafe {
            let Ok(e) = self.0.Suggest(&HSTRING::from(word)) else { return v };
            loop {
                let mut s = [PWSTR::null()];
                let mut got = 0;
                if e.Next(&mut s, Some(&mut got)) != S_OK || got == 0 {
                    break;
                }
                v.push(crate::shell::take(s[0]));
                if v.len() >= 8 {
                    break;
                }
            }
        }
        v
    }
    pub fn add(&self, word: &str) {
        unsafe {
            let _ = self.0.Add(&HSTRING::from(word));
        }
    }
    pub fn ignore(&self, word: &str) {
        unsafe {
            let _ = self.0.Ignore(&HSTRING::from(word));
        }
    }
    /// The replacement Windows would make on its own, as for "teh" → "the".
    pub fn auto_correction(&self, word: &str) -> Option<String> {
        let e = self.first_error(word)?;
        unsafe {
            if e.CorrectiveAction().ok()? != CORRECTIVE_ACTION_REPLACE {
                return None;
            }
            let r = crate::shell::take(e.Replacement().ok()?);
            (!r.is_empty() && r != word).then_some(r)
        }
    }
}
