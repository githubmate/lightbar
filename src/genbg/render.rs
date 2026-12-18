//! Rendering-Backend: GDI, wie der Rest von Lightbar (gdi32/msimg32 sind
//! ohnehin geladen – kein Direct2D, kein GDI+, keine neue Bibliothek).
//!
//! Gezeichnet wird bandweise: ein Zwischenbild nur für einen waagerechten
//! Streifen (höchstens `BAND_BYTES`), das nacheinander für jeden Streifen
//! wiederverwendet und dann ins Fenster kopiert wird. So flackert nichts, und
//! es gibt nie ein Vollbild-Bitmap neben der Fensterfläche, die Windows ohnehin
//! hält. Nach dem Zeichnen ist alles wieder freigegeben.

use std::mem::zeroed;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;

use super::scene::{Kind, Prim, Pt, Scene};

/// Größe des Bandpuffers (normal / Sparmodus).
pub const BAND_BYTES: usize = 1 << 20;
pub const BAND_BYTES_LOW: usize = 128 << 10;

#[derive(Default, Clone, Copy, Debug)]
pub struct Stats {
    pub bands: u32,
    pub band_bytes: usize,
    pub prims_drawn: u32,
}

fn tv(x: i32, y: i32, c: u32) -> TRIVERTEX {
    TRIVERTEX { x, y, Red: ((c & 0xff) << 8) as u16, Green: (c & 0xff00) as u16, Blue: ((c >> 8) & 0xff00) as u16, Alpha: 0 }
}

/// Grund (Verlaufsnetz) für die Zeilen top..bottom.
unsafe fn mesh(dc: HDC, s: &Scene, area: &RECT, verts: &mut Vec<TRIVERTEX>, tris: &mut Vec<GRADIENT_TRIANGLE>) {
    let (left, top, right, bottom) = (area.left, area.top, area.right, area.bottom);
    let m = s.mesh.max(8);
    let (c0, c1) = ((left / m).max(0), (right + m - 1) / m);
    let (r0, r1) = ((top / m).max(0), (bottom + m - 1) / m);
    let cols = (c1 - c0 + 1) as u32;
    for r in r0..r1 {
        verts.clear();
        tris.clear();
        for y in [r * m, ((r + 1) * m).min(s.h.max(1))] {
            for c in c0..=c1 {
                let x = (c * m).min(s.w.max(1));
                verts.push(tv(x, y, s.field.at(x as f32, y as f32).colorref()));
            }
        }
        for i in 0..cols - 1 {
            let (a, b, c, d) = (i, i + 1, cols + i + 1, cols + i);
            tris.push(GRADIENT_TRIANGLE { Vertex1: a, Vertex2: b, Vertex3: c });
            tris.push(GRADIENT_TRIANGLE { Vertex1: a, Vertex2: c, Vertex3: d });
        }
        GradientFill(dc, verts.as_ptr(), verts.len() as u32, tris.as_ptr() as _, tris.len() as u32, GRADIENT_FILL_TRIANGLE);
    }
}

unsafe fn with_pen(dc: HDC, color: u32, width: u16, f: impl FnOnce()) {
    if width <= 1 {
        SelectObject(dc, GetStockObject(DC_PEN));
        SetDCPenColor(dc, color);
        f();
    } else {
        let pen = CreatePen(PS_SOLID, width as i32, color);
        let old = SelectObject(dc, pen);
        f();
        SelectObject(dc, old);
        DeleteObject(pen);
    }
}

unsafe fn prim(dc: HDC, s: &Scene, p: &Prim, top: i32, bottom: i32) {
    let pts: &[Pt] = &s.pts[p.start as usize..(p.start + p.len) as usize];
    let raw = pts.as_ptr() as *const POINT;
    match p.kind {
        Kind::Line => with_pen(dc, p.color, p.width, || {
            Polyline(dc, raw, pts.len() as i32);
        }),
        Kind::Bezier => with_pen(dc, p.color, p.width, || {
            PolyBezier(dc, raw, pts.len() as u32);
        }),
        Kind::Fill | Kind::FillStroke => {
            SelectObject(dc, GetStockObject(DC_BRUSH));
            SetDCBrushColor(dc, p.color);
            if p.kind == Kind::Fill {
                SelectObject(dc, GetStockObject(NULL_PEN));
            } else {
                SelectObject(dc, GetStockObject(DC_PEN));
                SetDCPenColor(dc, p.color2);
            }
            Polygon(dc, raw, pts.len() as i32);
        }
        Kind::Segments => with_pen(dc, p.color, p.width, || {
            // Nur Strecken im Band, in Gruppen zu 256 (Puffer auf dem Stack).
            let mut buf = [POINT { x: 0, y: 0 }; 512];
            let counts = [2u32; 256];
            let mut n = 0;
            let grow = p.width as i32;
            for pair in pts.chunks_exact(2) {
                if pair[0].y.max(pair[1].y) + grow < top || pair[0].y.min(pair[1].y) - grow > bottom {
                    continue;
                }
                buf[n * 2] = POINT { x: pair[0].x, y: pair[0].y };
                buf[n * 2 + 1] = POINT { x: pair[1].x, y: pair[1].y };
                n += 1;
                if n == 256 {
                    PolyPolyline(dc, buf.as_ptr(), counts.as_ptr(), n as u32);
                    n = 0;
                }
            }
            if n > 0 {
                PolyPolyline(dc, buf.as_ptr(), counts.as_ptr(), n as u32);
            }
        }),
        Kind::Dots | Kind::Rings => {
            let r = p.r as i32;
            if p.kind == Kind::Dots {
                SelectObject(dc, GetStockObject(DC_BRUSH));
                SelectObject(dc, GetStockObject(NULL_PEN));
                SetDCBrushColor(dc, p.color);
            } else {
                SelectObject(dc, GetStockObject(NULL_BRUSH));
                SelectObject(dc, GetStockObject(DC_PEN));
                SetDCPenColor(dc, p.color);
            }
            for q in pts {
                if q.y + r < top || q.y - r > bottom {
                    continue;
                }
                if r == 0 {
                    SetPixelV(dc, q.x, q.y, p.color);
                } else if p.kind == Kind::Dots && r == 1 {
                    PatBlt(dc, q.x, q.y, 2, 2, PATCOPY);
                } else {
                    // Mit NULL_PEN fehlt rechts/unten ein Pixel (wie bei `util::round`).
                    let e = if p.kind == Kind::Dots { 2 } else { 1 };
                    Ellipse(dc, q.x - r, q.y - r, q.x + r + e, q.y + r + e);
                }
            }
        }
        Kind::Rects => {
            SelectObject(dc, GetStockObject(DC_BRUSH));
            SetDCBrushColor(dc, p.color);
            for r in pts.chunks_exact(2) {
                if r[1].y < top || r[0].y > bottom {
                    continue;
                }
                PatBlt(dc, r[0].x, r[0].y, r[1].x - r[0].x + 1, r[1].y - r[0].y + 1, PATCOPY);
            }
        }
        Kind::Tri if pts.len() == 3 => {
            let v = [tv(pts[0].x, pts[0].y, p.color), tv(pts[1].x, pts[1].y, p.color2), tv(pts[2].x, pts[2].y, p.color3)];
            let t = GRADIENT_TRIANGLE { Vertex1: 0, Vertex2: 1, Vertex3: 2 };
            GradientFill(dc, v.as_ptr(), 3, &t as *const _ as _, 1, GRADIENT_FILL_TRIANGLE);
        }
        Kind::Tri => {}
    }
}

/// Szene (oder Schwarz) für den Ausschnitt `r` zeichnen; `dc` ist schon auf
/// `r` beschnitten und hat Fensterkoordinaten.
pub unsafe fn draw(dc: HDC, s: Option<&Scene>, r: &RECT) -> u32 {
    let Some(s) = s else {
        SelectObject(dc, GetStockObject(DC_BRUSH));
        SetDCBrushColor(dc, 0);
        PatBlt(dc, r.left, r.top, r.right - r.left, r.bottom - r.top, PATCOPY);
        return 0;
    };
    let mut verts = Vec::new();
    let mut tris = Vec::new();
    mesh(dc, s, r, &mut verts, &mut tris);
    let mut n = 0;
    for p in &s.prims {
        if p.bottom < r.top || p.top > r.bottom {
            continue;
        }
        prim(dc, s, p, r.top, r.bottom);
        n += 1;
    }
    n
}

/// Band für Band nach `target` zeichnen (Ausschnitt `area` in Fensterkoordinaten).
/// `overlay` zeichnet je Band darüber (z. B. den Willkommenstext).
pub unsafe fn paint_into(target: HDC, area: &RECT, s: Option<&Scene>, budget: usize, overlay: &mut dyn FnMut(HDC)) -> Stats {
    let (rw, rh) = (area.right - area.left, area.bottom - area.top);
    let mut st = Stats::default();
    if rw <= 0 || rh <= 0 {
        return st;
    }
    let band = ((budget / (rw as usize * 4)) as i32).clamp(8, rh);
    let mem = CreateCompatibleDC(target);
    let bmp = if mem.is_null() { null_mut() } else { CreateCompatibleBitmap(target, rw, band) };
    if bmp.is_null() {
        // Kein Speicher für den Puffer: direkt zeichnen (kann kurz flackern).
        if !mem.is_null() {
            DeleteDC(mem);
        }
        let saved = SaveDC(target);
        IntersectClipRect(target, area.left, area.top, area.right, area.bottom);
        st.prims_drawn = draw(target, s, area);
        RestoreDC(target, saved);
        overlay(target);
        st.bands = 1;
        return st;
    }
    st.band_bytes = rw as usize * band as usize * 4;
    let old = SelectObject(mem, bmp);
    let mut y = area.top;
    while y < area.bottom {
        let bh = band.min(area.bottom - y);
        let saved = SaveDC(mem);
        SetViewportOrgEx(mem, -area.left, -y, null_mut());
        IntersectClipRect(mem, area.left, y, area.right, y + bh);
        let r = RECT { left: area.left, top: y, right: area.right, bottom: y + bh };
        st.prims_drawn += draw(mem, s, &r);
        overlay(mem);
        RestoreDC(mem, saved);
        BitBlt(target, area.left, y, rw, bh, mem, 0, 0, SRCCOPY);
        st.bands += 1;
        y += bh;
    }
    SelectObject(mem, old);
    DeleteObject(bmp);
    DeleteDC(mem);
    st
}

/// WM_PAINT eines Hintergrundfensters.
pub unsafe fn paint(hwnd: HWND, s: Option<&Scene>, budget: usize, overlay: &mut dyn FnMut(HDC)) -> Stats {
    let mut ps: PAINTSTRUCT = zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    let mut rc: RECT = zeroed();
    windows_sys::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut rc);
    let mut r: RECT = zeroed();
    let st = if IntersectRect(&mut r, &ps.rcPaint, &rc) != 0 { paint_into(hdc, &r, s, budget, overlay) } else { Stats::default() };
    EndPaint(hwnd, &ps);
    st
}
