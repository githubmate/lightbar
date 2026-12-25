//! Dateien auf App-Buttons ziehen – wie bei der Windows-Leiste:
//!
//! - Verweilt der Zeiger mit gezogenen Dateien etwa 500 ms über dem Button
//!   einer laufenden App, kommt deren Fenster nach vorne (dort lässt man dann
//!   ab).
//! - Auf den Button einer App abgelegt, öffnet sie die Dateien, ob sie läuft
//!   oder nicht. Konsolen und andere Programme, die Dateien ausführen würden,
//!   nehmen nichts an (`send::runs_files`).
//! - Auf eine freie Stelle der Leiste oder den Startknopf abgelegt, öffnet sich
//!   die Seite "Senden an" der Befehlszentrale.
//! - Sonst nimmt die Leiste nichts an (DROPEFFECT_NONE).
//!
//! Das Ablageziel (IDropTarget) hängt per RegisterDragDrop an jeder Leiste;
//! OLE muss dafür auf dem Leisten-Thread initialisiert sein.

use std::cell::{Cell, RefCell};
use std::time::Instant;

use windows::core::{implement, Result};
use windows::Win32::Foundation::{HWND as WHWND, POINTL};
use windows::Win32::System::Com::{IDataObject, DVASPECT_CONTENT, FORMATETC, TYMED_HGLOBAL};
use windows::Win32::System::Ole::*;
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Shell::HDROP;

use super::*;

/// Zeitgeber der Leiste für "Verweilen über einem Button".
const TIMER_DRAG_HOVER: usize = 21;
const HOVER_MS: u32 = 500;

thread_local! {
    /// Button (Platz-Schlüssel) unter dem Zeiger beim Ziehen, mit Leiste und Beginn.
    static HOVER: RefCell<Option<(isize, String, Instant)>> = const { RefCell::new(None) };
}

#[implement(IDropTarget)]
struct Target {
    bar: isize,
    /// Was gezogen wird; leer, wenn es keine Dateien sind.
    items: RefCell<crate::send::Items>,
    /// Antwort für den Button unter dem Zeiger: DragOver kommt ständig, die
    /// Frage an Windows nach der App soll es nicht.
    answer: RefCell<Option<(String, bool)>>,
}

/// Wohin etwas abgelegt würde.
enum Place {
    App(Group),
    /// "Senden an"-Seite.
    Free,
}

fn hdrop_format() -> FORMATETC {
    FORMATETC { cfFormat: CF_HDROP.0, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex: -1, tymed: TYMED_HGLOBAL.0 as u32 }
}

/// Gruppe unter einem Bildschirmpunkt.
unsafe fn group_at(bar: HWND, pt: &POINTL) -> Option<Group> {
    let mut p = POINT { x: pt.x, y: pt.y };
    ScreenToClient(bar, &mut p);
    let Hit::Task(i) = hit_at(bar, p.x, p.y) else { return None };
    with(|s| s.groups.get(i).cloned()).flatten()
}

impl Target_Impl {
    /// Ziel unter dem Zeiger, wenn es das Gezogene annimmt.
    unsafe fn place(&self, pt: &POINTL) -> Option<Place> {
        // Kopie: Die Fragen an Windows können Nachrichten verarbeiten.
        let items = self.items.borrow().clone();
        if items.paths.is_empty() {
            return None;
        }
        let bar = self.bar as HWND;
        if let Some(g) = group_at(bar, pt) {
            let known = self.answer.borrow().as_ref().filter(|(slot, _)| *slot == g.slot).map(|(_, ok)| *ok);
            let ok = known.unwrap_or_else(|| takes_files(&g, &items));
            *self.answer.borrow_mut() = Some((g.slot.clone(), ok));
            return ok.then_some(Place::App(g));
        }
        let mut p = POINT { x: pt.x, y: pt.y };
        ScreenToClient(bar, &mut p);
        (matches!(hit_at(bar, p.x, p.y), Hit::None | Hit::Start) && crate::settings::get().command_center).then_some(Place::Free)
    }

    unsafe fn over(&self, pt: &POINTL, effect: *mut DROPEFFECT) {
        let bar = self.bar as HWND;
        let g = group_at(bar, pt);
        // Verweilen über einer laufenden App: nach HOVER_MS deren Fenster holen.
        match g.as_ref().filter(|g| !g.windows.is_empty()) {
            Some(g) => {
                let same = HOVER.with(|h| h.borrow().as_ref().is_some_and(|(b, slot, _)| *b == self.bar && *slot == g.slot));
                if !same {
                    HOVER.with(|h| *h.borrow_mut() = Some((self.bar, g.slot.clone(), Instant::now())));
                    SetTimer(bar, TIMER_DRAG_HOVER, HOVER_MS, None);
                }
            }
            None => end_hover(),
        }
        if !effect.is_null() {
            *effect = if self.place(pt).is_some() { offered(*effect) } else { DROPEFFECT_NONE };
        }
    }
}

impl IDropTarget_Impl for Target_Impl {
    fn DragEnter(&self, data: Option<&IDataObject>, _keys: MODIFIERKEYS_FLAGS, pt: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        unsafe {
            *self.items.borrow_mut() = crate::send::Items::new(data.map(|d| dropped_files(d)).unwrap_or_default());
            *self.answer.borrow_mut() = None;
            // Ausgeblendete Leiste: beim Ziehen über den Streifen einblenden.
            if autohide_on() {
                autohide_tick(self.bar as HWND);
            }
            self.over(pt, effect);
        }
        Ok(())
    }

    fn DragOver(&self, _keys: MODIFIERKEYS_FLAGS, pt: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        unsafe { self.over(pt, effect) };
        Ok(())
    }

    fn DragLeave(&self) -> Result<()> {
        unsafe {
            end_hover();
            *self.items.borrow_mut() = Default::default();
            if autohide_on() {
                autohide_tick(self.bar as HWND);
            }
        }
        Ok(())
    }

    fn Drop(&self, data: Option<&IDataObject>, _keys: MODIFIERKEYS_FLAGS, pt: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        unsafe {
            end_hover();
            let place = self.place(pt);
            let items = self.items.take();
            // `data` ist beim Ablegen dasselbe wie bei DragEnter.
            let _ = data;
            if !effect.is_null() {
                *effect = if place.is_some() { offered(*effect) } else { DROPEFFECT_NONE };
            }
            match place {
                Some(Place::App(g)) => launch_with(&g, false, &items.paths),
                // Erst wenn das Ziehen zu Ende ist: Die Quelle wartet noch auf uns.
                Some(Place::Free) => crate::workflow::later(move || crate::command::send_files(items)),
                None => {}
            }
        }
        Ok(())
    }
}

/// Kopieren oder, wenn die Quelle nur das erlaubt, Verknüpfen. Nie Verschieben:
/// Dann würde die Quelle die Dateien löschen.
fn offered(allowed: DROPEFFECT) -> DROPEFFECT {
    [DROPEFFECT_COPY, DROPEFFECT_LINK].into_iter().find(|e| allowed.0 & e.0 != 0).unwrap_or(DROPEFFECT_NONE)
}

/// Pfade aus CF_HDROP.
unsafe fn dropped_files(data: &IDataObject) -> Vec<String> {
    let Ok(mut medium) = data.GetData(&hdrop_format()) else { return Vec::new() };
    let drop = HDROP(medium.u.hGlobal.0);
    let out = crate::send::paths_of(drop);
    ReleaseStgMedium(&mut medium);
    out
}

unsafe fn end_hover() {
    if let Some((bar, _, _)) = HOVER.with(|h| h.borrow_mut().take()) {
        KillTimer(bar as HWND, TIMER_DRAG_HOVER);
    }
}

/// TIMER_DRAG_HOVER der Leiste: Liegt der Zeiger noch über demselben Button,
/// dessen oberstes Fenster nach vorne holen. `true`, wenn der Zeitgeber uns gehört.
pub(super) unsafe fn on_timer(bar: HWND, id: usize) -> bool {
    if id != TIMER_DRAG_HOVER {
        return false;
    }
    KillTimer(bar, TIMER_DRAG_HOVER);
    let Some((b, slot, _)) = HOVER.with(|h| h.borrow().clone()) else { return true };
    if b != bar as isize {
        return true;
    }
    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    let still = group_at(bar, &POINTL { x: pt.x, y: pt.y }).filter(|g| g.slot == slot);
    if let Some(g) = still {
        if let Some(&h) = by_z_order(&g.windows).first() {
            activate(h);
        }
    }
    true
}

/// Leiste als Ablageziel anmelden (OLE auf diesem Thread bei Bedarf starten).
pub(super) unsafe fn register(bar: HWND) {
    thread_local! {
        static OLE: Cell<bool> = const { Cell::new(false) };
    }
    if !OLE.with(|o| o.replace(true)) {
        if let Err(e) = OleInitialize(None) {
            log(&format!("OLE nicht initialisiert, kein Ablegen auf App-Buttons: {e:?}"));
            return;
        }
    }
    let target: IDropTarget = Target { bar: bar as isize, items: Default::default(), answer: Default::default() }.into();
    if let Err(e) = RegisterDragDrop(WHWND(bar as _), &target) {
        log(&format!("RegisterDragDrop fehlgeschlagen: {e:?}"));
    }
}

pub(super) unsafe fn revoke(bar: HWND) {
    end_hover();
    let _ = RevokeDragDrop(WHWND(bar as _));
}
