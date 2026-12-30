//! UI Automation for the parts Oxide draws itself, so screen readers (and the
//! tests) can see and press tabs, toolbar buttons and menu entries. The hosted
//! file view and navigation pane bring their own accessibility.
#![allow(non_upper_case_globals)] // Windows names its constants this way.
use crate::shell::Sta;
use crate::{extract, leave, menu, window};
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::SAFEARRAY;
use windows::Win32::System::Ole::{SafeArrayCreateVector, SafeArrayPutElement};
use windows::Win32::System::Variant::*;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

#[derive(Clone)]
pub struct El {
    pub name: String,
    pub key: usize,
    pub kind: UIA_CONTROLTYPE_ID,
    pub rect: RECT,
    pub enabled: bool,
    pub checked: bool,
}

/// Whose elements a window has.
#[derive(Clone, Copy, PartialEq)]
pub enum Of {
    Main,
    Menu,
    Extraction,
    /// The dialog before closing, and the bar while waiting.
    Leave,
    LeaveBar,
    Update,
}

fn elements(h: HWND, of: Of) -> Vec<El> {
    match of {
        Of::Main => window::elements(),
        Of::Menu => {
            let all = menu::snapshot(h).into_iter();
            all.map(|s| El { name: s.name, key: s.index, kind: UIA_MenuItemControlTypeId, rect: s.rect, enabled: s.enabled, checked: s.checked }).collect()
        }
        Of::Extraction => extract::panel::elements(),
        Of::Leave => leave::elements(h, false),
        Of::LeaveBar => leave::elements(h, true),
        Of::Update => crate::update::page::elements(),
    }
}

pub fn get_object(h: HWND, w: WPARAM, l: LPARAM, of: Of) -> Option<LRESULT> {
    if l.0 as i32 != UiaRootObjectId {
        return None;
    }
    let p: IRawElementProviderSimple = root(h, of).into();
    Some(unsafe { UiaReturnRawElementProvider(h, w, l, &p) })
}

fn bounds(r: RECT) -> UiaRect {
    UiaRect { left: r.left as f64, top: r.top as f64, width: (r.right - r.left) as f64, height: (r.bottom - r.top) as f64 }
}

#[implement(IRawElementProviderSimple, IRawElementProviderFragment, IRawElementProviderFragmentRoot, Agile = false)]
struct Root(Sta<RootState>);
struct RootState {
    h: HWND,
    of: Of,
}
impl std::ops::Deref for Root {
    type Target = RootState;
    fn deref(&self) -> &RootState {
        &self.0
    }
}
impl Root {
    fn child(&self, key: usize) -> IRawElementProviderFragment {
        Child(Sta::new(ChildState { h: self.h, of: self.of, key })).into()
    }
}

fn root(h: HWND, of: Of) -> Root {
    Root(Sta::new(RootState { h, of }))
}

const OPTIONS: ProviderOptions = ProviderOptions(ProviderOptions_ServerSideProvider.0 | ProviderOptions_UseComThreading.0);

impl IRawElementProviderSimple_Impl for Root_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(OPTIONS)
    }
    fn GetPatternProvider(&self, _: UIA_PATTERN_ID) -> Result<IUnknown> {
        Err(Error::empty())
    }
    fn GetPropertyValue(&self, id: UIA_PROPERTY_ID) -> Result<VARIANT> {
        Ok(match id {
            UIA_ControlTypePropertyId if self.of == Of::Menu => VARIANT::from(UIA_MenuControlTypeId.0),
            _ => VARIANT::default(),
        })
    }
    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        unsafe { UiaHostProviderFromHwnd(self.h) }
    }
}
impl IRawElementProviderFragment_Impl for Root_Impl {
    fn Navigate(&self, d: NavigateDirection) -> Result<IRawElementProviderFragment> {
        let e = elements(self.h, self.of);
        let hit = match d {
            NavigateDirection_FirstChild => e.first(),
            NavigateDirection_LastChild => e.last(),
            _ => None,
        };
        hit.map(|e| self.child(e.key)).ok_or_else(Error::empty)
    }
    fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
        Err(Error::empty())
    }
    fn BoundingRectangle(&self) -> Result<UiaRect> {
        Ok(UiaRect::default())
    }
    fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
        Err(Error::empty())
    }
    fn SetFocus(&self) -> Result<()> {
        Ok(())
    }
    fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> {
        Ok(self.to_interface())
    }
}
impl IRawElementProviderFragmentRoot_Impl for Root_Impl {
    fn ElementProviderFromPoint(&self, x: f64, y: f64) -> Result<IRawElementProviderFragment> {
        let (x, y) = (x as i32, y as i32);
        let e = elements(self.h, self.of);
        let hit = e.iter().rev().find(|e| x >= e.rect.left && x < e.rect.right && y >= e.rect.top && y < e.rect.bottom);
        hit.map(|e| self.child(e.key)).ok_or_else(Error::empty)
    }
    fn GetFocus(&self) -> Result<IRawElementProviderFragment> {
        Err(Error::empty())
    }
}

#[implement(IRawElementProviderSimple, IRawElementProviderFragment, IInvokeProvider, Agile = false)]
struct Child(Sta<ChildState>);
struct ChildState {
    h: HWND,
    of: Of,
    key: usize,
}
impl std::ops::Deref for Child {
    type Target = ChildState;
    fn deref(&self) -> &ChildState {
        &self.0
    }
}
impl Child {
    fn el(&self) -> Result<El> {
        let gone = || Error::from_hresult(HRESULT(UIA_E_ELEMENTNOTAVAILABLE as i32));
        elements(self.h, self.of).into_iter().find(|e| e.key == self.key).ok_or_else(gone)
    }
}
impl IRawElementProviderSimple_Impl for Child_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(OPTIONS)
    }
    fn GetPatternProvider(&self, id: UIA_PATTERN_ID) -> Result<IUnknown> {
        if id == UIA_InvokePatternId { Ok(self.to_interface::<IInvokeProvider>().into()) } else { Err(Error::empty()) }
    }
    fn GetPropertyValue(&self, id: UIA_PROPERTY_ID) -> Result<VARIANT> {
        let e = self.el()?;
        Ok(match id {
            UIA_NamePropertyId => VARIANT::from(BSTR::from(e.name)),
            UIA_ControlTypePropertyId => VARIANT::from(e.kind.0),
            UIA_IsEnabledPropertyId => VARIANT::from(e.enabled),
            UIA_IsControlElementPropertyId | UIA_IsContentElementPropertyId => VARIANT::from(true),
            UIA_ItemStatusPropertyId if e.checked => VARIANT::from(BSTR::from("selected")),
            _ => VARIANT::default(),
        })
    }
    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        Err(Error::empty())
    }
}
impl IRawElementProviderFragment_Impl for Child_Impl {
    fn Navigate(&self, d: NavigateDirection) -> Result<IRawElementProviderFragment> {
        let root = root(self.h, self.of);
        if d == NavigateDirection_Parent {
            return Ok(root.into());
        }
        let e = elements(self.h, self.of);
        let i = e.iter().position(|e| e.key == self.key).ok_or_else(Error::empty)?;
        let hit = match d {
            NavigateDirection_NextSibling => e.get(i + 1),
            NavigateDirection_PreviousSibling => i.checked_sub(1).and_then(|i| e.get(i)),
            _ => None,
        };
        hit.map(|e| root.child(e.key)).ok_or_else(Error::empty)
    }
    fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
        unsafe {
            let a = SafeArrayCreateVector(VT_I4, 0, 2);
            for (i, v) in [UiaAppendRuntimeId as i32, self.key as i32].iter().enumerate() {
                SafeArrayPutElement(a, &(i as i32), v as *const i32 as _)?;
            }
            Ok(a)
        }
    }
    fn BoundingRectangle(&self) -> Result<UiaRect> {
        Ok(bounds(self.el()?.rect))
    }
    fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
        Err(Error::empty())
    }
    fn SetFocus(&self) -> Result<()> {
        Ok(())
    }
    fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> {
        Ok(root(self.h, self.of).into())
    }
}
impl IInvokeProvider_Impl for Child_Impl {
    /// Posted, so the caller is not blocked while a menu is open.
    fn Invoke(&self) -> Result<()> {
        if !self.el()?.enabled {
            return Err(Error::from_hresult(HRESULT(UIA_E_ELEMENTNOTENABLED as i32)));
        }
        let m = if self.of == Of::Menu { menu::WM_PICK } else { window::WM_PRESS };
        unsafe { PostMessageW(Some(self.h), m, WPARAM(self.key), LPARAM(0)) }
    }
}
