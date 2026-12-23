//! Glass surfaces that refract what the window drew beneath them.
//! Added by RustTaskManager; not part of the original crate.
//!
//! Only the area around each surface is copied, into a texture with a mip chain
//! that the shader uses for blurring. Frames without glass never reach this code.

use anyhow::{Context, Result};
use gpui::{BackdropStyle, MAX_BACKDROP_SHAPES, PaintBackdrop};
use windows::Win32::Graphics::{
    Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP,
    Direct3D11::{
        D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_BOX,
        D3D11_RESOURCE_MISC_GENERATE_MIPS, D3D11_TEXTURE2D_DESC, ID3D11Buffer,
        ID3D11DepthStencilView, ID3D11Device, ID3D11DeviceContext, ID3D11PixelShader,
        ID3D11RenderTargetView, ID3D11SamplerState, ID3D11ShaderResourceView, ID3D11Texture2D,
        ID3D11VertexShader,
    },
};

use super::{
    ShaderModule, ShaderStage, create_constant_buffer, create_fragment_shader,
    create_vertex_shader, shader_bytes, update_buffer,
};

const MIP_COUNT: u32 = 6;

/// Mirrors `BackdropParams` in `shaders.hlsl`.
#[derive(Clone, Copy)]
#[repr(C)]
struct Params {
    bounds: [f32; 4],
    mask: [f32; 4],
    /// Origin of the snapshot in the target, then the size of its valid area.
    snapshot: [f32; 4],
    texture_size: [f32; 2],
    shape_count: f32,
    _pad: f32,
    shapes: [[f32; 4]; MAX_BACKDROP_SHAPES],
    style: BackdropStyle,
}

pub(super) struct BackdropRenderer {
    vertex: ID3D11VertexShader,
    pixel: ID3D11PixelShader,
    params: ID3D11Buffer,
    snapshot: Option<Snapshot>,
}

struct Snapshot {
    texture: ID3D11Texture2D,
    view: ID3D11ShaderResourceView,
    size: [u32; 2],
}

/// The part of the target a surface may read: `[left, top, right, bottom]`.
fn sampled_area(backdrop: &PaintBackdrop, target: [u32; 2]) -> Option<[u32; 4]> {
    let bounds = backdrop.bounds.intersect(&backdrop.content_mask.bounds);
    if bounds.size.width.0 <= 0. || bounds.size.height.0 <= 0. {
        return None;
    }
    // Trilinear blurring reads about two blur radii around a displaced point.
    let reach = backdrop.style.refraction.abs() * 1.5 + backdrop.style.blur * 2. + 2.;
    let low = |origin: f32| (origin - reach).floor().max(0.) as u32;
    let high = |edge: f32, limit: u32| ((edge + reach).ceil().max(0.) as u32).min(limit);
    let area = [
        low(bounds.origin.x.0),
        low(bounds.origin.y.0),
        high(bounds.origin.x.0 + bounds.size.width.0, target[0]),
        high(bounds.origin.y.0 + bounds.size.height.0, target[1]),
    ];
    (area[0] < area[2] && area[1] < area[3]).then_some(area)
}

impl BackdropRenderer {
    pub(super) fn new(device: &ID3D11Device) -> Result<Self> {
        Ok(Self {
            vertex: create_vertex_shader(
                device,
                shader_bytes(ShaderModule::Backdrop, ShaderStage::Vertex)?,
            )?,
            pixel: create_fragment_shader(
                device,
                shader_bytes(ShaderModule::Backdrop, ShaderStage::Fragment)?,
            )?,
            params: create_constant_buffer::<Params>(device)?
                .context("creating backdrop constants")?,
            snapshot: None,
        })
    }

    /// Frees the snapshot once a frame has no glass left.
    pub(super) fn release_snapshot(&mut self) {
        self.snapshot = None;
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw(
        &mut self,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        target: &ID3D11Texture2D,
        target_view: &ID3D11RenderTargetView,
        depth_view: Option<&ID3D11DepthStencilView>,
        sampler: &Option<ID3D11SamplerState>,
        backdrop: &PaintBackdrop,
    ) -> Result<()> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { target.GetDesc(&mut desc) };
        let Some(area) = sampled_area(backdrop, [desc.Width, desc.Height]) else {
            return Ok(());
        };
        let size = [area[2] - area[0], area[3] - area[1]];
        self.ensure_snapshot(device, desc, size)?;
        let snapshot = self.snapshot.as_ref().context("missing backdrop snapshot")?;

        let bounds = backdrop.bounds;
        let mask = backdrop.content_mask.bounds;
        update_buffer(
            context,
            &self.params,
            &[Params {
                bounds: [
                    bounds.origin.x.0,
                    bounds.origin.y.0,
                    bounds.size.width.0,
                    bounds.size.height.0,
                ],
                mask: [
                    mask.origin.x.0,
                    mask.origin.y.0,
                    mask.size.width.0,
                    mask.size.height.0,
                ],
                snapshot: [area[0] as f32, area[1] as f32, size[0] as f32, size[1] as f32],
                texture_size: snapshot.size.map(|side| side as f32),
                shape_count: backdrop.shape_count as f32,
                _pad: 0.,
                shapes: backdrop.shapes,
                style: backdrop.style,
            }],
        )?;
        let source = D3D11_BOX {
            left: area[0],
            top: area[1],
            front: 0,
            right: area[2],
            bottom: area[3],
            back: 1,
        };
        unsafe {
            // A texture can't be the output and the source of a copy at once.
            context.OMSetRenderTargets(None, None);
            context.CopySubresourceRegion(
                &snapshot.texture,
                0,
                0,
                0,
                0,
                target,
                0,
                Some(&source),
            );
            context.GenerateMips(&snapshot.view);
            context.OMSetRenderTargets(Some(&[Some(target_view.clone())]), None);
            // The shader mixes with the snapshot itself, which keeps the window's own
            // transparency intact.
            context.OMSetBlendState(None, None, u32::MAX);
            context.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
            context.VSSetShader(&self.vertex, None);
            context.PSSetShader(&self.pixel, None);
            context.VSSetConstantBuffers(2, Some(&[Some(self.params.clone())]));
            context.PSSetConstantBuffers(2, Some(&[Some(self.params.clone())]));
            context.PSSetSamplers(0, Some(std::slice::from_ref(sampler)));
            context.PSSetShaderResources(0, Some(&[Some(snapshot.view.clone())]));
            context.Draw(4, 0);
            context.PSSetShaderResources(0, Some(&[None]));
            context.OMSetRenderTargets(Some(&[Some(target_view.clone())]), depth_view);
        }
        Ok(())
    }

    /// Grows the snapshot in steps, so resizing a window does not reallocate every frame.
    fn ensure_snapshot(
        &mut self,
        device: &ID3D11Device,
        target: D3D11_TEXTURE2D_DESC,
        needed: [u32; 2],
    ) -> Result<()> {
        let current = self.snapshot.as_ref().map_or([0, 0], |snapshot| snapshot.size);
        if current[0] >= needed[0] && current[1] >= needed[1] {
            return Ok(());
        }
        let size = [0, 1].map(|axis| current[axis].max(needed[axis].next_multiple_of(128)));
        let desc = D3D11_TEXTURE2D_DESC {
            Width: size[0],
            Height: size[1],
            MipLevels: MIP_COUNT,
            BindFlags: (D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET).0 as u32,
            MiscFlags: D3D11_RESOURCE_MISC_GENERATE_MIPS.0 as u32,
            ..target
        };
        let mut texture = None;
        unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture))? };
        let texture = texture.context("creating backdrop texture")?;
        let mut view = None;
        unsafe { device.CreateShaderResourceView(&texture, None, Some(&mut view))? };
        self.snapshot = Some(Snapshot {
            texture,
            view: view.context("creating backdrop view")?,
            size,
        });
        Ok(())
    }
}
