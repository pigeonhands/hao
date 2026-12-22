//! Draw an [`egui`] UI over the game from the render hook. Enable with the
//! `egui` feature.
//!
//! egui's font atlas is uploaded to a [`Texture2D`] (point-sampled, so solid
//! fills stay opaque) and bound through a `Material`; a change to part of the
//! atlas is written as that block of pixels. Its tessellated triangles (with
//! their colours converted from gamma to linear) are gathered into a
//! [`Mesh`] per run of primitives sharing a texture, and each is
//! drawn with one call into an [`OverlaySurface`], which draws it on top of the
//! game's own UI. In a game whose build left `Mesh`'s setters or
//! `Texture2D.SetPixels` out, the triangles are emitted a vertex at a time
//! with [`gl`](crate::gl) and the whole atlas is uploaded instead. See
//! [`on_egui`].

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use hao_il2cpp_runtime::{GcHandle, Object, Result};

use crate::egui_mesh::{batch_meshes, delta_rgba, patch_atlas, rgba_to_colors};
use crate::{
    gl, input, screen, Color, Material, Matrix4x4, Mesh, OverlaySurface, Shader, Texture2D,
    TextureFormat,
};

static UI_SCALE: AtomicU32 = AtomicU32::new(0);
static NEXT_USER_TEX: AtomicU64 = AtomicU64::new(1);
static USER_TEXTURES: std::sync::LazyLock<Mutex<HashMap<u64, GcHandle>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

/// Scales the egui overlay UI. A value of 0.5 makes the UI half-size; 2.0 makes
/// it double-size. Font rasterization quality is preserved — only the coordinate
/// space is scaled. Pass 0.0 to reset to the default (1.0).
pub fn set_ui_scale(scale: f32) {
    if scale <= 0.0 {
        UI_SCALE.store(0, Ordering::Relaxed);
    } else {
        UI_SCALE.store(scale.to_bits(), Ordering::Relaxed);
    }
}

/// The current egui overlay scale (see [`set_ui_scale`]); 1.0 by default. The
/// overlay's point space is screen pixels divided by this.
pub fn ui_scale() -> f32 {
    let bits = UI_SCALE.load(Ordering::Relaxed);
    if bits == 0 {
        1.0
    } else {
        f32::from_bits(bits)
    }
}

/// Registers a Unity texture object for use in egui as a user texture.
///
/// Returns a [`egui::TextureId::User`] id that can be passed to egui's
/// `Image` widget via `SizedTexture`. The texture object is GC-pinned so it
/// won't be collected while registered.
pub fn register_user_texture(object: Object) -> Result<egui::TextureId> {
    let id = NEXT_USER_TEX.fetch_add(1, Ordering::Relaxed);
    let handle = GcHandle::new(crate::il2cpp()?, object);
    USER_TEXTURES.lock().unwrap().insert(id, handle);
    Ok(egui::TextureId::User(id))
}

/// Removes a previously registered user texture.
pub fn unregister_user_texture(id: egui::TextureId) {
    if let egui::TextureId::User(n) = id {
        USER_TEXTURES.lock().unwrap().remove(&n);
    }
}

/// Runs `ui` every frame to build and draw an egui interface over the game.
///
/// Call it once (e.g. from `on_init`). The egui context, font texture and
/// material are created on the render thread on the first frame. Mouse input is
/// fed from `UnityEngine.Input`.
pub fn on_egui(ui: impl Fn(&egui::Context) + Send + Sync + 'static) -> Result<()> {
    let ui = Arc::new(ui);
    let state: Mutex<Option<EguiState>> = Mutex::new(None);
    // The render hook fires once per camera, so several times per frame. Run egui
    // (input + layout) only on the first callback of each frame: otherwise a click
    // edge is read in whichever camera's pass happened to catch it, so presses get
    // dropped. The render target persists, so one draw per frame is enough.
    let last_frame = std::sync::atomic::AtomicI32::new(-1);
    crate::on_render(move |_camera| {
        match crate::time::frame_count() {
            Ok(frame) if last_frame.swap(frame, std::sync::atomic::Ordering::Relaxed) == frame => {
                return
            }
            _ => {}
        }
        let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
        let state = match guard.as_mut() {
            Some(state) => state,
            None => match EguiState::new() {
                Ok(state) => guard.insert(state),
                Err(e) => {
                    tracing::error!("egui init failed: {}", e);
                    return;
                }
            },
        };
        if let Err(e) = state.frame(&*ui) {
            tracing::error!("egui frame failed: {}", e);
        }
    })
}

struct EguiState {
    ctx: egui::Context,
    /// Kept alive across frames: the GC doesn't scan Rust memory.
    material: GcHandle,
    texture: Option<(GcHandle, [usize; 2])>,
    /// A CPU copy of the font atlas (RGBA), patched from egui's texture deltas.
    atlas: Vec<u8>,
    /// Whether a changed block of the atlas is written on its own; cleared
    /// when the game turns out not to have `Texture2D.SetPixels`.
    atlas_blocks: bool,
    /// The mesh the triangles are drawn through, if the game has what that
    /// takes.
    mesh: MeshPath,
    /// Previous state of the left/right mouse buttons, so a press or release is
    /// sent to egui only on the edge (egui is event-based, not level-based).
    pointer_down: [bool; 2],
    /// Previous held state of each key in [`KEYS`], for the same edge detection
    /// (read from the held state, as GetKeyDown is unreliable off the main thread).
    keys_down: [bool; KEYS.len()],
    /// Previous held state of typeable keys for the fallback text input path.
    text_keys_down: [bool; TEXT_KEYS.len()],
    /// Whether `Input.inputString` has ever returned a non-empty string. Once
    /// it does, the fallback key-to-char path is disabled.
    input_string_works: bool,
    /// The top-most render target egui draws into and is composited from.
    surface: OverlaySurface,
}

/// How the tessellated triangles reach Unity.
enum MeshPath {
    /// Not looked at yet (or the mesh was destroyed and is to be remade).
    Untried,
    /// Through this mesh, rebuilt for every batch.
    Mesh(GcHandle),
    /// A vertex at a time with [`gl`]: the game lacks a method the mesh
    /// needs, or a mesh draw failed.
    Immediate,
}

/// Non-text keys forwarded to egui for editing and navigation. Typed characters
/// go through `Input.inputString` instead (see [`EguiState::raw_input`]).
const KEYS: &[(crate::KeyCode, egui::Key)] = {
    use crate::KeyCode as K;
    use egui::Key;
    &[
        (K::BACKSPACE, Key::Backspace),
        (K::DELETE, Key::Delete),
        (K::RETURN, Key::Enter),
        (K::TAB, Key::Tab),
        (K::ESCAPE, Key::Escape),
        (K::LEFT, Key::ArrowLeft),
        (K::RIGHT, Key::ArrowRight),
        (K::UP, Key::ArrowUp),
        (K::DOWN, Key::ArrowDown),
        (K::HOME, Key::Home),
        (K::END, Key::End),
        (K::PAGE_UP, Key::PageUp),
        (K::PAGE_DOWN, Key::PageDown),
        (K::SPACE, Key::Space),
        // With a held ctrl/cmd these drive select-all/copy/paste/cut/undo.
        (K::A, Key::A),
        (K::C, Key::C),
        (K::V, Key::V),
        (K::X, Key::X),
        (K::Z, Key::Z),
    ]
};

/// Typeable keys for the fallback text input path. Each entry is a key code, the
/// lowercase char, and the shifted char. Used only when `Input.inputString` is
/// unavailable — it doesn't handle non-US layouts, but covers the common case.
const TEXT_KEYS: &[(crate::KeyCode, char, char)] = {
    use crate::KeyCode as K;
    &[
        (K::A, 'a', 'A'),
        (K::B, 'b', 'B'),
        (K::C, 'c', 'C'),
        (K::D, 'd', 'D'),
        (K::E, 'e', 'E'),
        (K::F, 'f', 'F'),
        (K::G, 'g', 'G'),
        (K::H, 'h', 'H'),
        (K::I, 'i', 'I'),
        (K::J, 'j', 'J'),
        (K::K, 'k', 'K'),
        (K::L, 'l', 'L'),
        (K::M, 'm', 'M'),
        (K::N, 'n', 'N'),
        (K::O, 'o', 'O'),
        (K::P, 'p', 'P'),
        (K::Q, 'q', 'Q'),
        (K::R, 'r', 'R'),
        (K::S, 's', 'S'),
        (K::T, 't', 'T'),
        (K::U, 'u', 'U'),
        (K::V, 'v', 'V'),
        (K::W, 'w', 'W'),
        (K::X, 'x', 'X'),
        (K::Y, 'y', 'Y'),
        (K::Z, 'z', 'Z'),
        (K::ALPHA0, '0', ')'),
        (K::ALPHA1, '1', '!'),
        (K::ALPHA2, '2', '@'),
        (K::ALPHA3, '3', '#'),
        (K(52), '4', '$'),
        (K(53), '5', '%'),
        (K(54), '6', '^'),
        (K(55), '7', '&'),
        (K(56), '8', '*'),
        (K(57), '9', '('),
        (K::SPACE, ' ', ' '),
    ]
};

/// A mesh for the overlay's triangles, kept across scene loads as the
/// material is, after checking the game has every method it is filled and
/// drawn with.
fn make_mesh() -> Result<GcHandle> {
    let mut missing = Vec::new();
    crate::mesh::check_drawing(&mut missing);
    if let Some((_, error)) = missing.into_iter().next() {
        return Err(error);
    }
    let mesh = Mesh::new()?;
    mesh.set_hide_flags(crate::HideFlags::HIDE_AND_DONT_SAVE)?;
    mesh.mark_dynamic()?;
    Ok(GcHandle::new(crate::il2cpp()?, mesh.object()))
}

/// Builds the egui material: a textured, vertex-coloured, alpha-blended shader.
/// `HideAndDontSave` keeps Unity from destroying it (and throwing NRE on later
/// use) when a scene loads, which `DontDestroyOnLoad` does not do for assets.
fn make_material() -> Result<Material> {
    let (name, shader) = match Shader::find("Sprites/Default")? {
        Some(shader) => ("Sprites/Default", shader),
        None => (
            "UI/Default",
            Shader::find("UI/Default")?.ok_or_else(|| {
                hao_il2cpp_runtime::Error::NotFound("a sprite/UI shader for egui".into())
            })?,
        ),
    };
    tracing::debug!(shader = name, "egui material shader");
    let material = Material::new(shader)?;
    material.set_hide_flags(crate::HideFlags::HIDE_AND_DONT_SAVE)?;
    Ok(material)
}

impl EguiState {
    fn new() -> Result<Self> {
        let ctx = egui::Context::default();
        if let Ok((w, h)) = screen::size() {
            tracing::info!(w, h, scale = ui_scale(), "egui overlay: screen size");
        }
        let material = make_material()?;
        Ok(Self {
            ctx,
            material: GcHandle::new(crate::il2cpp()?, material.object()),
            texture: None,
            atlas: Vec::new(),
            atlas_blocks: true,
            mesh: MeshPath::Untried,
            pointer_down: [false; 2],
            keys_down: [false; KEYS.len()],
            text_keys_down: [false; TEXT_KEYS.len()],
            input_string_works: false,
            surface: OverlaySurface::new("hao-egui-overlay"),
        })
    }

    fn material(&self) -> Material {
        Material(self.material.target())
    }

    /// Rebuilds the material and font texture if a scene load destroyed them
    /// despite `HideAndDontSave`. The GC handles keep the C# wrappers alive, so
    /// their sizes survive; only the underlying Unity objects are remade.
    fn ensure_alive(&mut self) -> Result<()> {
        if let MeshPath::Mesh(mesh) = &self.mesh {
            if !Mesh(mesh.target()).is_alive()? {
                self.mesh = MeshPath::Untried;
            }
        }
        if self.material().is_alive()? {
            return Ok(());
        }
        tracing::debug!("egui: resources were destroyed, recreating");
        self.material = GcHandle::new(crate::il2cpp()?, make_material()?.object());
        if let Some((_, size)) = self.texture.take() {
            self.ensure_texture(size)?;
            if !self.atlas.is_empty() {
                Texture2D(self.texture.as_ref().unwrap().0.target()).load_raw(&self.atlas)?;
            }
        }
        Ok(())
    }

    fn frame(&mut self, ui: &(impl Fn(&egui::Context) + ?Sized)) -> Result<()> {
        self.ensure_alive()?;
        let (sw, sh) = screen::size()?;
        let (iw, ih) = (sw.max(1), sh.max(1));
        let scale = ui_scale();
        let inv = 1.0 / scale;
        // Point space is larger than screen when scale < 1 → smaller UI.
        let (pw, ph) = (iw as f32 * inv, ih as f32 * inv);
        // Render texture matches point space so 1 point = 1 pixel → crisp text.
        // The Canvas bilinearly downscales the larger texture to screen size.
        let tex_w = (iw as f32 * inv) as i32;
        let tex_h = (ih as f32 * inv) as i32;

        let input = self.raw_input(pw, ph, inv)?;
        let mut output = self.ctx.run_pass(input, |ctx| ui(ctx));
        for (id, deltas) in &output.textures_delta.set {
            if matches!(id, egui::TextureId::Managed(_)) {
                for delta in deltas {
                    self.update_texture(delta)?;
                }
            }
        }
        // The `.set` deltas are uploaded above; mark the whole delta consumed so
        // epaint's `TexturesDelta::drop` debug_assert passes (a debug build would
        // otherwise panic here). `.free` ids aren't reclaimed in Unity yet.
        output.textures_delta.clear();
        let primitives = self.ctx.tessellate(output.shapes, 1.0);
        self.render(pw, ph, (tex_w, tex_h), &primitives)
    }

    fn raw_input(&mut self, pw: f32, ph: f32, inv: f32) -> Result<egui::RawInput> {
        use crate::KeyCode as K;
        let held = |k| input::key(k).unwrap_or(false);
        let ctrl = held(K::LEFT_CONTROL) || held(K::RIGHT_CONTROL);
        let modifiers = egui::Modifiers {
            alt: held(K::LEFT_ALT) || held(K::RIGHT_ALT),
            ctrl,
            shift: held(K::LEFT_SHIFT) || held(K::RIGHT_SHIFT),
            mac_cmd: false,
            command: ctrl,
        };

        let mouse = input::mouse_position()?;
        // Unity mouse is in pixel coords (bottom-left origin). Scale to point
        // space (top-left origin): x_pt = x_px * inv, y_pt = ph - y_px * inv.
        let pos = egui::pos2(mouse.x * inv, ph - mouse.y * inv);
        let mut events = vec![egui::Event::PointerMoved(pos)];
        for (i, (button, egui_button)) in [
            (0, egui::PointerButton::Primary),
            (1, egui::PointerButton::Secondary),
        ]
        .into_iter()
        .enumerate()
        {
            // Send an event only when the button changes state, so egui gets one
            // press and one release per click rather than a press every frame
            // (which left drags stuck to the cursor).
            let down = input::mouse_button(button)?;
            if down != self.pointer_down[i] {
                self.pointer_down[i] = down;
                events.push(egui::Event::PointerButton {
                    pos,
                    button: egui_button,
                    pressed: down,
                    modifiers,
                });
            }
        }

        let scroll = input::scroll_delta()?;
        if scroll.x != 0.0 || scroll.y != 0.0 {
            events.push(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta: egui::vec2(scroll.x, scroll.y),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers,
            });
        }

        // Non-text keys, edge-detected from the held state (see KEYS).
        for (i, &(key_code, key)) in KEYS.iter().enumerate() {
            let down = held(key_code);
            if down != self.keys_down[i] {
                self.keys_down[i] = down;
                events.push(egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: down,
                    repeat: false,
                    modifiers,
                });
            }
        }

        // Typed characters. Prefer Unity's `Input.inputString` (handles
        // layout, shift, IME), falling back to manual key-to-char conversion
        // when it's unavailable or consistently empty.
        if let Ok(typed) = input::input_string() {
            if !typed.is_empty() {
                self.input_string_works = true;
            }
            for c in typed.chars().filter(|c| !c.is_control()) {
                events.push(egui::Event::Text(c.to_string()));
            }
        }

        // Fallback: generate text events from individual key edges when
        // inputString isn't delivering characters. Doesn't handle non-US
        // layouts, but covers the common case.
        if !self.input_string_works {
            let shift = held(K::LEFT_SHIFT) || held(K::RIGHT_SHIFT);
            for (i, &(key_code, lower, upper)) in TEXT_KEYS.iter().enumerate() {
                let down = held(key_code);
                if down && !self.text_keys_down[i] {
                    let ch = if shift { upper } else { lower };
                    events.push(egui::Event::Text(ch.to_string()));
                }
                self.text_keys_down[i] = down;
            }
        }

        Ok(egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(pw, ph),
            )),
            events,
            ..Default::default()
        })
    }

    /// Patches the CPU atlas with a texture delta and uploads the change: the
    /// changed block alone when it is one, the whole atlas otherwise.
    fn update_texture(&mut self, delta: &egui::epaint::ImageDelta) -> Result<()> {
        let [dw, dh] = delta.image.resolution();
        let pixels = delta_rgba(delta);
        let Some([x, y]) = delta.pos else {
            self.atlas = pixels;
            self.ensure_texture([dw, dh])?;
            return self.atlas_texture().load_raw(&self.atlas);
        };
        let full = self.texture.as_ref().map(|(_, s)| *s).unwrap_or([dw, dh]);
        if !patch_atlas(&mut self.atlas, full[0], [x, y], [dw, dh], &pixels) {
            return Ok(());
        }
        if self.atlas_blocks {
            let block = self.atlas_texture().set_pixels(
                x as i32,
                y as i32,
                dw as i32,
                dh as i32,
                &rgba_to_colors(&pixels),
            );
            match block {
                Ok(()) => return Ok(()),
                Err(e) => {
                    tracing::info!("egui: uploading the whole atlas on each change: {e}");
                    self.atlas_blocks = false;
                }
            }
        }
        self.atlas_texture().load_raw(&self.atlas)
    }

    /// The font atlas texture; only called once [`ensure_texture`] has made it.
    ///
    /// [`ensure_texture`]: Self::ensure_texture
    fn atlas_texture(&self) -> Texture2D {
        Texture2D(self.texture.as_ref().unwrap().0.target())
    }

    fn ensure_texture(&mut self, size: [usize; 2]) -> Result<()> {
        if self.texture.as_ref().map(|(_, s)| *s) != Some(size) {
            let texture = Texture2D::new(size[0] as i32, size[1] as i32, TextureFormat::RGBA32)?;
            // Survive scene loads, as for the material.
            texture.set_hide_flags(crate::HideFlags::HIDE_AND_DONT_SAVE)?;
            // Point sampling: egui's solid fills sample the atlas's white texel, and
            // bilinear filtering blends it with transparent neighbours, which capped
            // every fill's alpha below 1 and made the whole UI look see-through.
            texture.set_filter_mode(crate::FilterMode::POINT)?;
            let handle = GcHandle::new(crate::il2cpp()?, texture.object());
            self.texture = Some((handle, size));
        }
        Ok(())
    }

    /// The mesh to draw through, made on first use; `None` when triangles
    /// are emitted with [`gl`] instead.
    fn mesh(&mut self) -> Option<Mesh> {
        if matches!(self.mesh, MeshPath::Untried) {
            self.mesh = match make_mesh() {
                Ok(mesh) => MeshPath::Mesh(mesh),
                Err(e) => {
                    tracing::info!("egui: drawing a vertex at a time: {e}");
                    MeshPath::Immediate
                }
            };
        }
        match &self.mesh {
            MeshPath::Mesh(mesh) => Some(Mesh(mesh.target())),
            MeshPath::Untried | MeshPath::Immediate => None,
        }
    }

    fn render(
        &mut self,
        w: f32,
        h: f32,
        size: (i32, i32),
        primitives: &[egui::ClippedPrimitive],
    ) -> Result<()> {
        if self.texture.is_none() {
            return Ok(());
        }
        if let Some(mesh) = self.mesh() {
            match self.render_meshes(mesh, w, h, size, primitives) {
                Ok(()) => return Ok(()),
                Err(e) => {
                    tracing::warn!("egui: mesh drawing failed, drawing a vertex at a time: {e}");
                    self.mesh = MeshPath::Immediate;
                }
            }
        }
        self.render_immediate(w, h, size, primitives)
    }

    /// Draws the primitives as meshes: one per run that shares a texture.
    fn render_meshes(
        &mut self,
        mesh: Mesh,
        w: f32,
        h: f32,
        size: (i32, i32),
        primitives: &[egui::ClippedPrimitive],
    ) -> Result<()> {
        let atlas = self.atlas_texture().object();
        let material = self.material();
        let batches = {
            let user_textures = USER_TEXTURES.lock().unwrap_or_else(|e| e.into_inner());
            batch_meshes(primitives.iter().filter_map(|primitive| {
                let egui::epaint::Primitive::Mesh(mesh) = &primitive.primitive else {
                    return None;
                };
                let texture = match mesh.texture_id {
                    egui::TextureId::Managed(_) => atlas,
                    egui::TextureId::User(id) => {
                        user_textures.get(&id).map_or(atlas, GcHandle::target)
                    }
                };
                Some((mesh, texture))
            }))
        };
        self.surface.draw(size, Color::CLEAR, || {
            gl::push_matrix()?;
            // Flip Y so egui's top-left origin maps to Unity's bottom-left.
            gl::load_pixel_matrix(0.0, w, h, 0.0)?;
            for batch in &batches {
                material.set_main_texture(Texture2D(batch.texture))?;
                mesh.clear()?;
                mesh.set_vertices(&batch.vertices)?;
                mesh.set_uv(&batch.uv)?;
                mesh.set_colors(&batch.colors)?;
                mesh.set_triangles(&batch.triangles)?;
                material.set_pass(0)?;
                mesh.draw_now(Matrix4x4::IDENTITY)?;
            }
            gl::pop_matrix()
        })
    }

    /// Draws the primitives a vertex at a time with [`gl`].
    fn render_immediate(
        &mut self,
        w: f32,
        h: f32,
        size: (i32, i32),
        primitives: &[egui::ClippedPrimitive],
    ) -> Result<()> {
        let Some((atlas_handle, _)) = &self.texture else {
            return Ok(());
        };
        let atlas_obj = atlas_handle.target();
        let material = self.material();
        material.set_main_texture(Texture2D(atlas_obj))?;

        let user_textures = USER_TEXTURES.lock().unwrap();

        // Draw the tessellated UI into the overlay surface (cleared transparent so
        // last frame's UI doesn't linger), which composites it on top of the game.
        self.surface.draw(size, Color::CLEAR, || {
            gl::push_matrix()?;
            // Flip Y so egui's top-left origin maps to Unity's bottom-left.
            gl::load_pixel_matrix(0.0, w, h, 0.0)?;
            let mut active_texture = atlas_obj;
            for primitive in primitives {
                let egui::epaint::Primitive::Mesh(mesh) = &primitive.primitive else {
                    continue;
                };
                let wanted = match mesh.texture_id {
                    egui::TextureId::Managed(_) => atlas_obj,
                    egui::TextureId::User(id) => match user_textures.get(&id) {
                        Some(handle) => handle.target(),
                        None => atlas_obj,
                    },
                };
                if wanted != active_texture {
                    material.set_main_texture(Texture2D(wanted))?;
                    active_texture = wanted;
                }
                material.set_pass(0)?;
                gl::begin(gl::Mode::Triangles)?;
                for &index in &mesh.indices {
                    let v = mesh.vertices[index as usize];
                    // egui's Color32 is gamma (sRGB); Unity's linear colour space
                    // wants linear values from GL.Color, so convert (otherwise the
                    // dark UI is brightened into grey). Both are premultiplied.
                    let c = egui::Rgba::from(v.color);
                    gl::color(Color::rgba(c.r(), c.g(), c.b(), c.a()))?;
                    gl::tex_coord(v.uv.x, v.uv.y)?;
                    gl::vertex(v.pos.x, v.pos.y)?;
                }
                gl::end()?;
            }
            gl::pop_matrix()
        })
    }
}
