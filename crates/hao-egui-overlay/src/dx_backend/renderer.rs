//! egui → Direct3D11 renderer.
//!
//! Mirrors the Vulkan backend's shared egui driving (gather input → `run_pass` →
//! apply texture deltas → `tessellate` → flatten meshes to vertex/index arrays)
//! and paints the result with a tiny HLSL pipeline. The game's device/context
//! are taken from the hooked swap chain; the render-target view of the back
//! buffer is cached and rebuilt on resize. The game's pipeline state is saved
//! before drawing and restored after, so the overlay never corrupts the game's
//! own rendering.

use std::collections::HashMap;
use std::ffi::c_void;

use windows::core::{s, PCSTR};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{
    ID3DBlob, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST, D3D_PRIMITIVE_TOPOLOGY,
};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_R16_UINT, DXGI_FORMAT_R32G32_FLOAT, DXGI_FORMAT_R8G8B8A8_UNORM,
};
use windows::Win32::Graphics::Dxgi::IDXGISwapChain;

use crate::input::{self, KEY_COUNT};

const VERTEX_SHADER: &[u8] = br#"
cbuffer Globals : register(b0) { float2 screen_size; float2 _pad; };
struct VSIn  { float2 pos : POSITION; float2 uv : TEXCOORD0; float4 col : COLOR0; };
struct PSIn  { float4 pos : SV_POSITION; float2 uv : TEXCOORD0; float4 col : COLOR0; };
PSIn main(VSIn i) {
    PSIn o;
    o.pos = float4(2.0 * i.pos.x / screen_size.x - 1.0,
                   1.0 - 2.0 * i.pos.y / screen_size.y, 0.0, 1.0);
    o.uv = i.uv;
    o.col = i.col;
    return o;
}
"#;

const PIXEL_SHADER: &[u8] = br#"
Texture2D tex : register(t0);
SamplerState smp : register(s0);
struct PSIn { float4 pos : SV_POSITION; float2 uv : TEXCOORD0; float4 col : COLOR0; };
float4 main(PSIn i) : SV_TARGET { return i.col * tex.Sample(smp, i.uv); }
"#;

/// Bytes per egui vertex: pos(2×f32) + uv(2×f32) + color(4×u8).
const VERTEX_SIZE: usize = 20;

struct Texture {
    _tex: ID3D11Texture2D,
    srv: ID3D11ShaderResourceView,
    size: [u32; 2],
}

pub(super) struct Renderer {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    input_layout: ID3D11InputLayout,
    blend: ID3D11BlendState,
    rasterizer: ID3D11RasterizerState,
    sampler: ID3D11SamplerState,
    cbuffer: ID3D11Buffer,
    vertex_buffer: Option<(ID3D11Buffer, usize)>,
    index_buffer: Option<(ID3D11Buffer, usize)>,
    rtv: Option<ID3D11RenderTargetView>,
    textures: HashMap<egui::TextureId, Texture>,
    ctx: egui::Context,
    pointer_down: [bool; 2],
    keys_down: [bool; KEY_COUNT],
    last_pos: Option<egui::Pos2>,
}

fn blob_bytes(blob: &ID3DBlob) -> &[u8] {
    unsafe {
        std::slice::from_raw_parts(blob.GetBufferPointer() as *const u8, blob.GetBufferSize())
    }
}

unsafe fn compile(src: &[u8], target: PCSTR) -> windows::core::Result<ID3DBlob> {
    let mut code: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    let r = unsafe {
        D3DCompile(
            src.as_ptr() as *const c_void,
            src.len(),
            PCSTR::null(),
            None,
            None,
            s!("main"),
            target,
            0,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    r?;
    Ok(code.expect("D3DCompile reported success but produced no bytecode"))
}

impl Renderer {
    pub(super) fn new(swapchain: &IDXGISwapChain) -> windows::core::Result<Self> {
        let device: ID3D11Device = unsafe { swapchain.GetDevice()? };
        let context = unsafe { device.GetImmediateContext()? };

        let vs_blob = unsafe { compile(VERTEX_SHADER, s!("vs_5_0"))? };
        let ps_blob = unsafe { compile(PIXEL_SHADER, s!("ps_5_0"))? };

        let mut vs = None;
        unsafe { device.CreateVertexShader(blob_bytes(&vs_blob), None, Some(&mut vs))? };
        let mut ps = None;
        unsafe { device.CreatePixelShader(blob_bytes(&ps_blob), None, Some(&mut ps))? };

        let elements = [
            D3D11_INPUT_ELEMENT_DESC {
                SemanticName: s!("POSITION"),
                SemanticIndex: 0,
                Format: DXGI_FORMAT_R32G32_FLOAT,
                InputSlot: 0,
                AlignedByteOffset: 0,
                InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            },
            D3D11_INPUT_ELEMENT_DESC {
                SemanticName: s!("TEXCOORD"),
                SemanticIndex: 0,
                Format: DXGI_FORMAT_R32G32_FLOAT,
                InputSlot: 0,
                AlignedByteOffset: 8,
                InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            },
            D3D11_INPUT_ELEMENT_DESC {
                SemanticName: s!("COLOR"),
                SemanticIndex: 0,
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                InputSlot: 0,
                AlignedByteOffset: 16,
                InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            },
        ];
        let mut input_layout = None;
        unsafe {
            device.CreateInputLayout(&elements, blob_bytes(&vs_blob), Some(&mut input_layout))?
        };

        // Premultiplied-alpha blending, matching the Vulkan backend.
        let rt_blend = D3D11_RENDER_TARGET_BLEND_DESC {
            BlendEnable: true.into(),
            SrcBlend: D3D11_BLEND_ONE,
            DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
            BlendOp: D3D11_BLEND_OP_ADD,
            SrcBlendAlpha: D3D11_BLEND_ONE,
            DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
            BlendOpAlpha: D3D11_BLEND_OP_ADD,
            RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
        };
        let mut blend_desc = D3D11_BLEND_DESC::default();
        blend_desc.RenderTarget[0] = rt_blend;
        let mut blend = None;
        unsafe { device.CreateBlendState(&blend_desc, Some(&mut blend))? };

        let rast_desc = D3D11_RASTERIZER_DESC {
            FillMode: D3D11_FILL_SOLID,
            CullMode: D3D11_CULL_NONE,
            ScissorEnable: true.into(),
            DepthClipEnable: true.into(),
            ..Default::default()
        };
        let mut rasterizer = None;
        unsafe { device.CreateRasterizerState(&rast_desc, Some(&mut rasterizer))? };

        let samp_desc = D3D11_SAMPLER_DESC {
            Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
            ..Default::default()
        };
        let mut sampler = None;
        unsafe { device.CreateSamplerState(&samp_desc, Some(&mut sampler))? };

        // 16-byte constant buffer: float2 screen_size + padding.
        let cb_desc = D3D11_BUFFER_DESC {
            ByteWidth: 16,
            Usage: D3D11_USAGE_DYNAMIC,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
            ..Default::default()
        };
        let mut cbuffer = None;
        unsafe { device.CreateBuffer(&cb_desc, None, Some(&mut cbuffer))? };

        Ok(Self {
            device,
            context,
            vs: vs.unwrap(),
            ps: ps.unwrap(),
            input_layout: input_layout.unwrap(),
            blend: blend.unwrap(),
            rasterizer: rasterizer.unwrap(),
            sampler: sampler.unwrap(),
            cbuffer: cbuffer.unwrap(),
            vertex_buffer: None,
            index_buffer: None,
            rtv: None,
            textures: HashMap::new(),
            ctx: egui::Context::default(),
            pointer_down: [false; 2],
            keys_down: [false; KEY_COUNT],
            last_pos: None,
        })
    }

    /// Drop the cached render-target view; the next frame rebuilds it (after a
    /// swap-chain resize the old back buffers are gone).
    pub(super) fn invalidate_target(&mut self) {
        self.rtv = None;
    }

    pub(super) fn render(&mut self, swapchain: &IDXGISwapChain) -> windows::core::Result<()> {
        let Some(draw) = crate::get_draw() else {
            return Ok(());
        };

        let back_buffer: ID3D11Texture2D = unsafe { swapchain.GetBuffer(0)? };
        let mut tex_desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { back_buffer.GetDesc(&mut tex_desc) };
        let (width, height) = (tex_desc.Width, tex_desc.Height);

        if self.rtv.is_none() {
            let mut rtv = None;
            unsafe {
                self.device
                    .CreateRenderTargetView(&back_buffer, None, Some(&mut rtv))?
            };
            self.rtv = rtv;
        }

        let scale = crate::ui_scale();
        let inv = 1.0 / scale;
        let (pw, ph) = (width as f32 * inv, height as f32 * inv);

        self.ctx.set_pixels_per_point(scale);
        let raw_input = input::gather(
            pw,
            ph,
            inv,
            &mut self.pointer_down,
            &mut self.keys_down,
            &mut self.last_pos,
        );
        let mut output = self.ctx.run_pass(raw_input, |ctx| {
            draw(ctx);
            crate::paint_cursor(ctx);
        });

        for (id, deltas) in &output.textures_delta.set {
            for delta in deltas {
                self.update_texture(*id, delta)?;
            }
        }
        for id in &output.textures_delta.free {
            self.textures.remove(id);
        }
        output.textures_delta.clear();

        let primitives = self.ctx.tessellate(output.shapes, scale);

        // Flatten egui meshes to vertex/index arrays plus per-mesh draw commands.
        // Indices are 16-bit and per-mesh; each mesh's base vertex is applied via
        // DrawIndexed's BaseVertexLocation so the 16-bit range is never exceeded.
        let mut vertices: Vec<u8> = Vec::new();
        let mut indices: Vec<u16> = Vec::new();
        let mut cmds: Vec<DrawCmdFull> = Vec::new();
        for prim in &primitives {
            let egui::epaint::Primitive::Mesh(mesh) = &prim.primitive else {
                continue;
            };
            if mesh.vertices.is_empty() || mesh.indices.is_empty() {
                continue;
            }
            let vertex_base = (vertices.len() / VERTEX_SIZE) as i32;
            let index_offset = indices.len() as u32;
            for v in &mesh.vertices {
                vertices.extend_from_slice(&v.pos.x.to_le_bytes());
                vertices.extend_from_slice(&v.pos.y.to_le_bytes());
                vertices.extend_from_slice(&v.uv.x.to_le_bytes());
                vertices.extend_from_slice(&v.uv.y.to_le_bytes());
                vertices.extend_from_slice(&v.color.to_array());
            }
            indices.extend(mesh.indices.iter().map(|&i| i as u16));
            cmds.push(DrawCmdFull {
                index_offset,
                index_count: mesh.indices.len() as u32,
                clip: prim.clip_rect,
                texture: mesh.texture_id,
                vertex_base,
            });
        }

        if cmds.is_empty() {
            return Ok(());
        }

        self.upload_vertices(&vertices)?;
        self.upload_indices(&indices)?;
        self.write_screen_size(pw, ph)?;

        let backup = StateBackup::capture(&self.context);
        self.draw(width, height, scale, &cmds);
        backup.restore(&self.context);
        Ok(())
    }

    fn update_texture(
        &mut self,
        id: egui::TextureId,
        delta: &egui::epaint::ImageDelta,
    ) -> windows::core::Result<()> {
        let [dw, dh] = delta.image.size();
        let pixels: Vec<u8> = match &delta.image {
            egui::epaint::ImageData::Color(image) => {
                image.pixels.iter().flat_map(|p| p.to_array()).collect()
            }
        };

        match delta.pos {
            None => {
                let desc = D3D11_TEXTURE2D_DESC {
                    Width: dw as u32,
                    Height: dh as u32,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                    SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                    ..Default::default()
                };
                let data = D3D11_SUBRESOURCE_DATA {
                    pSysMem: pixels.as_ptr() as *const c_void,
                    SysMemPitch: (dw * 4) as u32,
                    SysMemSlicePitch: 0,
                };
                let mut tex = None;
                unsafe {
                    self.device
                        .CreateTexture2D(&desc, Some(&data), Some(&mut tex))?
                };
                let tex = tex.unwrap();
                let mut srv = None;
                unsafe {
                    self.device
                        .CreateShaderResourceView(&tex, None, Some(&mut srv))?
                };
                self.textures.insert(
                    id,
                    Texture {
                        _tex: tex,
                        srv: srv.unwrap(),
                        size: [dw as u32, dh as u32],
                    },
                );
            }
            Some([x, y]) => {
                if let Some(t) = self.textures.get(&id) {
                    let box_ = D3D11_BOX {
                        left: x as u32,
                        top: y as u32,
                        front: 0,
                        right: (x + dw) as u32,
                        bottom: (y + dh) as u32,
                        back: 1,
                    };
                    unsafe {
                        self.context.UpdateSubresource(
                            &t._tex,
                            0,
                            Some(&box_),
                            pixels.as_ptr() as *const c_void,
                            (dw * 4) as u32,
                            0,
                        )
                    };
                    let _ = t.size;
                }
            }
        }
        Ok(())
    }

    fn upload_vertices(&mut self, bytes: &[u8]) -> windows::core::Result<()> {
        let need = bytes.len().max(VERTEX_SIZE);
        if self.vertex_buffer.as_ref().map(|(_, cap)| *cap) < Some(need) {
            self.vertex_buffer = Some((
                self.make_dynamic_buffer(need, D3D11_BIND_VERTEX_BUFFER)?,
                need,
            ));
        }
        let (buf, _) = self.vertex_buffer.as_ref().unwrap();
        self.write_buffer(buf, bytes);
        Ok(())
    }

    fn upload_indices(&mut self, indices: &[u16]) -> windows::core::Result<()> {
        let bytes: &[u8] =
            unsafe { std::slice::from_raw_parts(indices.as_ptr() as *const u8, indices.len() * 2) };
        let need = bytes.len().max(2);
        if self.index_buffer.as_ref().map(|(_, cap)| *cap) < Some(need) {
            self.index_buffer = Some((
                self.make_dynamic_buffer(need, D3D11_BIND_INDEX_BUFFER)?,
                need,
            ));
        }
        let (buf, _) = self.index_buffer.as_ref().unwrap();
        self.write_buffer(buf, bytes);
        Ok(())
    }

    fn make_dynamic_buffer(
        &self,
        size: usize,
        bind: D3D11_BIND_FLAG,
    ) -> windows::core::Result<ID3D11Buffer> {
        let desc = D3D11_BUFFER_DESC {
            ByteWidth: size as u32,
            Usage: D3D11_USAGE_DYNAMIC,
            BindFlags: bind.0 as u32,
            CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
            ..Default::default()
        };
        let mut buf = None;
        unsafe { self.device.CreateBuffer(&desc, None, Some(&mut buf))? };
        Ok(buf.unwrap())
    }

    fn write_buffer(&self, buffer: &ID3D11Buffer, bytes: &[u8]) {
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            if self
                .context
                .Map(buffer, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))
                .is_ok()
            {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), mapped.pData as *mut u8, bytes.len());
                self.context.Unmap(buffer, 0);
            }
        }
    }

    fn write_screen_size(&self, pw: f32, ph: f32) -> windows::core::Result<()> {
        let data = [pw, ph, 0.0, 0.0];
        self.write_buffer(&self.cbuffer, unsafe {
            std::slice::from_raw_parts(data.as_ptr() as *const u8, 16)
        });
        Ok(())
    }

    fn draw(&self, width: u32, height: u32, scale: f32, cmds: &[DrawCmdFull]) {
        let ctx = &self.context;
        let stride = VERTEX_SIZE as u32;
        let offset = 0u32;
        let vb = self.vertex_buffer.as_ref().map(|(b, _)| b.clone());
        let ib = self.index_buffer.as_ref().map(|(b, _)| b.clone());

        unsafe {
            ctx.IASetInputLayout(&self.input_layout);
            ctx.IASetVertexBuffers(0, 1, Some(&vb), Some(&stride), Some(&offset));
            if let Some(ib) = ib.as_ref() {
                ctx.IASetIndexBuffer(ib, DXGI_FORMAT_R16_UINT, 0);
            }
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY(
                D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST.0,
            ));
            ctx.VSSetShader(&self.vs, None);
            ctx.VSSetConstantBuffers(0, Some(&[Some(self.cbuffer.clone())]));
            ctx.PSSetShader(&self.ps, None);
            ctx.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            ctx.OMSetBlendState(&self.blend, Some(&[0.0; 4]), 0xffff_ffff);
            ctx.RSSetState(&self.rasterizer);
            ctx.OMSetRenderTargets(Some(std::slice::from_ref(&self.rtv)), None);

            let viewport = D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: width as f32,
                Height: height as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            };
            ctx.RSSetViewports(Some(&[viewport]));

            for cmd in cmds {
                // Scissor rect in physical pixels.
                let min_x = (cmd.clip.min.x * scale).max(0.0) as i32;
                let min_y = (cmd.clip.min.y * scale).max(0.0) as i32;
                let max_x = (cmd.clip.max.x * scale).min(width as f32) as i32;
                let max_y = (cmd.clip.max.y * scale).min(height as f32) as i32;
                if max_x <= min_x || max_y <= min_y {
                    continue;
                }
                let rect = windows::Win32::Foundation::RECT {
                    left: min_x,
                    top: min_y,
                    right: max_x,
                    bottom: max_y,
                };
                ctx.RSSetScissorRects(Some(&[rect]));

                if let Some(t) = self.textures.get(&cmd.texture) {
                    ctx.PSSetShaderResources(0, Some(&[Some(t.srv.clone())]));
                } else {
                    continue;
                }
                ctx.DrawIndexed(cmd.index_count, cmd.index_offset, cmd.vertex_base);
            }
        }
    }
}

// A draw command plus the per-mesh base vertex for DrawIndexed.
struct DrawCmdFull {
    index_offset: u32,
    index_count: u32,
    clip: egui::Rect,
    texture: egui::TextureId,
    vertex_base: i32,
}

/// The game pipeline state the overlay overwrites, saved before drawing and
/// restored after so the game's own rendering is undisturbed. Covers the
/// Input-Assembler, Vertex/Pixel shader stages (slot 0), Rasterizer and
/// Output-Merger state the [`Renderer::draw`] pass sets.
struct StateBackup {
    input_layout: Option<ID3D11InputLayout>,
    topology: D3D_PRIMITIVE_TOPOLOGY,
    vertex_buffer: Option<ID3D11Buffer>,
    vb_stride: u32,
    vb_offset: u32,
    index_buffer: Option<ID3D11Buffer>,
    ib_format: DXGI_FORMAT,
    ib_offset: u32,
    vs: Option<ID3D11VertexShader>,
    vs_cbuffer: [Option<ID3D11Buffer>; 1],
    ps: Option<ID3D11PixelShader>,
    ps_srv: [Option<ID3D11ShaderResourceView>; 1],
    ps_sampler: [Option<ID3D11SamplerState>; 1],
    rasterizer: Option<ID3D11RasterizerState>,
    viewports: Vec<D3D11_VIEWPORT>,
    scissors: Vec<windows::Win32::Foundation::RECT>,
    blend: Option<ID3D11BlendState>,
    blend_factor: [f32; 4],
    sample_mask: u32,
    rtv: [Option<ID3D11RenderTargetView>; 1],
    dsv: Option<ID3D11DepthStencilView>,
}

impl StateBackup {
    fn capture(ctx: &ID3D11DeviceContext) -> Self {
        unsafe {
            let input_layout = ctx.IAGetInputLayout().ok();
            let topology = ctx.IAGetPrimitiveTopology();

            let mut vertex_buffer = None;
            let mut vb_stride = 0u32;
            let mut vb_offset = 0u32;
            ctx.IAGetVertexBuffers(
                0,
                1,
                Some(&mut vertex_buffer),
                Some(&mut vb_stride),
                Some(&mut vb_offset),
            );

            let mut index_buffer = None;
            let mut ib_format = DXGI_FORMAT::default();
            let mut ib_offset = 0u32;
            ctx.IAGetIndexBuffer(
                Some(&mut index_buffer),
                Some(&mut ib_format),
                Some(&mut ib_offset),
            );

            let mut vs = None;
            ctx.VSGetShader(&mut vs, None, None);
            let mut vs_cbuffer = [None];
            ctx.VSGetConstantBuffers(0, Some(&mut vs_cbuffer));

            let mut ps = None;
            ctx.PSGetShader(&mut ps, None, None);
            let mut ps_srv = [None];
            ctx.PSGetShaderResources(0, Some(&mut ps_srv));
            let mut ps_sampler = [None];
            ctx.PSGetSamplers(0, Some(&mut ps_sampler));

            let rasterizer = ctx.RSGetState().ok();

            let mut num_vp = 0u32;
            ctx.RSGetViewports(&mut num_vp, None);
            let mut viewports = vec![D3D11_VIEWPORT::default(); num_vp as usize];
            if num_vp > 0 {
                ctx.RSGetViewports(&mut num_vp, Some(viewports.as_mut_ptr()));
            }

            let mut num_sc = 0u32;
            ctx.RSGetScissorRects(&mut num_sc, None);
            let mut scissors = vec![windows::Win32::Foundation::RECT::default(); num_sc as usize];
            if num_sc > 0 {
                ctx.RSGetScissorRects(&mut num_sc, Some(scissors.as_mut_ptr()));
            }

            let mut blend = None;
            let mut blend_factor = [0.0f32; 4];
            let mut sample_mask = 0u32;
            ctx.OMGetBlendState(
                Some(&mut blend),
                Some(&mut blend_factor),
                Some(&mut sample_mask),
            );

            let mut rtv = [None];
            let mut dsv = None;
            ctx.OMGetRenderTargets(Some(&mut rtv), Some(&mut dsv));

            StateBackup {
                input_layout,
                topology,
                vertex_buffer,
                vb_stride,
                vb_offset,
                index_buffer,
                ib_format,
                ib_offset,
                vs,
                vs_cbuffer,
                ps,
                ps_srv,
                ps_sampler,
                rasterizer,
                viewports,
                scissors,
                blend,
                blend_factor,
                sample_mask,
                rtv,
                dsv,
            }
        }
    }

    fn restore(self, ctx: &ID3D11DeviceContext) {
        unsafe {
            ctx.IASetInputLayout(self.input_layout.as_ref());
            ctx.IASetPrimitiveTopology(self.topology);
            ctx.IASetVertexBuffers(
                0,
                1,
                Some(&self.vertex_buffer),
                Some(&self.vb_stride),
                Some(&self.vb_offset),
            );
            ctx.IASetIndexBuffer(self.index_buffer.as_ref(), self.ib_format, self.ib_offset);
            ctx.VSSetShader(self.vs.as_ref(), None);
            ctx.VSSetConstantBuffers(0, Some(&self.vs_cbuffer));
            ctx.PSSetShader(self.ps.as_ref(), None);
            ctx.PSSetShaderResources(0, Some(&self.ps_srv));
            ctx.PSSetSamplers(0, Some(&self.ps_sampler));
            ctx.RSSetState(self.rasterizer.as_ref());
            if !self.viewports.is_empty() {
                ctx.RSSetViewports(Some(&self.viewports));
            }
            if !self.scissors.is_empty() {
                ctx.RSSetScissorRects(Some(&self.scissors));
            }
            ctx.OMSetBlendState(
                self.blend.as_ref(),
                Some(&self.blend_factor),
                self.sample_mask,
            );
            ctx.OMSetRenderTargets(Some(&self.rtv), self.dsv.as_ref());
        }
    }
}
