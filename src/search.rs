//! Turns search text into a results folder, with the same query language
//! Explorer uses (`kind:picture size:>1mb date:today *.txt`).
use crate::shell::Pidl;
use windows::Win32::System::Com::*;
use windows::Win32::System::Search::*;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::Shell::*;
use windows::core::*;

pub fn results(query: &str, base: &Pidl) -> Result<Pidl> {
    unsafe {
        let m: IQueryParserManager = CoCreateInstance(&QueryParserManager, None, CLSCTX_INPROC_SERVER)?;
        let p: IQueryParser = m.CreateLoadedParser(w!("SystemIndex"), 0x409)?;
        m.InitializeOptions(false, true, &p)?;
        let (mut raw, now) = (None, GetLocalTime());
        let parsed = p.Parse(&HSTRING::from(query), None::<&IEnumUnknown>)?;
        parsed.GetQuery(Some(&mut raw), None)?;
        let raw = raw.ok_or_else(|| Error::from(windows::Win32::Foundation::E_FAIL))?;
        let cond = parsed.Resolve(&raw, SQRO_DONT_SPLIT_WORDS, Some(&now))?;
        let s: ISearchFolderItemFactory = CoCreateInstance(&SearchFolderItemFactory, None, CLSCTX_INPROC_SERVER)?;
        s.SetDisplayName(&HSTRING::from(format!("Search Results in {}", base.title())))?;
        s.SetScope(&crate::ext::array(std::slice::from_ref(base))?)?;
        s.SetCondition(&cond)?;
        Pidl::own(s.GetIDList()?).ok_or_else(|| windows::Win32::Foundation::E_FAIL.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn accepts_explorers_query_language() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let base = Pidl::parse(r"C:\Windows").unwrap();
        for q in ["note 3", "*.txt", "kind:picture size:>1mb", "date:today", "a & \"b", "(", "%"] {
            let p = results(q, &base).unwrap_or_else(|e| panic!("{q}: {e}"));
            assert_eq!(p.title(), "Search Results in Windows");
        }
    }
}
