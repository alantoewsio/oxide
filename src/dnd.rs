//! Dropping files on tabs and breadcrumbs. Hovering over a tab opens it.
use crate::shell::{Pidl, Sta};
use crate::window::{App, Hot};
use std::cell::{Cell, RefCell};
use std::time::Instant;
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::IDataObject;
use windows::Win32::System::Ole::*;
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Shell::{BHID_SFObject, IShellFolder};
use windows::core::*;

#[implement(IDropTarget, Agile = false)]
pub struct Target(Sta<TargetState>);
pub struct TargetState {
    app: &'static App,
    data: RefCell<Option<IDataObject>>,
    over: Cell<Option<Hot>>,
    since: Cell<Instant>,
    /// The drop target of the folder under the pointer.
    inner: RefCell<Option<IDropTarget>>,
}
impl std::ops::Deref for Target {
    type Target = TargetState;
    fn deref(&self) -> &TargetState {
        &self.0
    }
}
impl Target {
    pub fn new(app: &'static App) -> Target {
        Target(Sta::new(TargetState {
            app,
            data: RefCell::new(None),
            over: Cell::new(None),
            since: Cell::new(Instant::now()),
            inner: RefCell::new(None),
        }))
    }
    fn leave(&self) {
        let t = self.inner.borrow_mut().take();
        if let Some(t) = t {
            unsafe {
                let _ = t.DragLeave();
            }
        }
    }
    fn folder_target(&self, p: &Pidl) -> Option<IDropTarget> {
        unsafe { p.item().ok()?.BindToHandler::<_, IShellFolder>(None, &BHID_SFObject).ok()?.CreateViewObject(self.app.hwnd()).ok() }
    }
    fn track(&self, keys: MODIFIERKEYS_FLAGS, pt: &POINTL, effect: *mut DROPEFFECT) {
        let allowed = unsafe { *effect };
        let spot = self.app.spot_at(POINT { x: pt.x, y: pt.y }).filter(|h| matches!(h, Hot::Tab(_) | Hot::Close(_) | Hot::Crumb(_)));
        if spot != self.over.get() {
            self.leave();
            self.over.set(spot);
            self.since.set(Instant::now());
            let t = spot.and_then(|h| self.app.spot_place(h)).and_then(|p| self.folder_target(&p));
            if let (Some(t), Some(d)) = (&t, &*self.data.borrow()) {
                let mut e = allowed;
                unsafe {
                    let _ = t.DragEnter(d, keys, *pt, &mut e);
                }
            }
            *self.inner.borrow_mut() = t;
        }
        if let Some(Hot::Tab(id)) = spot
            && self.since.get().elapsed().as_millis() > 600
            && self.app.current().is_some_and(|t| t.id != id)
        {
            self.app.activate(id);
        }
        let t = self.inner.borrow().clone();
        unsafe {
            *effect = DROPEFFECT_NONE;
            if let Some(t) = t {
                let mut e = allowed;
                if t.DragOver(keys, *pt, &mut e).is_ok() {
                    *effect = e;
                }
            }
        }
    }
}
impl IDropTarget_Impl for Target_Impl {
    fn DragEnter(&self, d: Ref<IDataObject>, k: MODIFIERKEYS_FLAGS, pt: &POINTL, e: *mut DROPEFFECT) -> Result<()> {
        *self.data.borrow_mut() = d.cloned();
        self.over.set(None);
        self.track(k, pt, e);
        Ok(())
    }
    fn DragOver(&self, k: MODIFIERKEYS_FLAGS, pt: &POINTL, e: *mut DROPEFFECT) -> Result<()> {
        self.track(k, pt, e);
        Ok(())
    }
    fn DragLeave(&self) -> Result<()> {
        self.leave();
        self.over.set(None);
        *self.data.borrow_mut() = None;
        Ok(())
    }
    fn Drop(&self, d: Ref<IDataObject>, k: MODIFIERKEYS_FLAGS, pt: &POINTL, e: *mut DROPEFFECT) -> Result<()> {
        self.track(k, pt, e);
        let t = self.inner.borrow_mut().take();
        self.over.set(None);
        *self.data.borrow_mut() = None;
        match (t, d.as_ref()) {
            (Some(t), Some(d)) => unsafe { t.Drop(d, k, *pt, e) },
            _ => Ok(()),
        }
    }
}
