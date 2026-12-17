//! JPEG -> YUYV/MJPEG conversion and v4l2loopback output for webcam use.

use anyhow::{Context, Result, bail};
use jpeg_decoder::PixelFormat;
use v4l::buffer::Type;
use v4l::format::{FieldOrder, Format, FourCC};
use v4l::io::mmap::Stream as MmapStream;
use v4l::io::traits::OutputStream;
use v4l::prelude::Device;
use v4l::video::Output;

fn clamp_u8(v: i32) -> u8 {
    if v < 0 {
        0
    } else if v > 255 {
        255
    } else {
        v as u8
    }
}

fn rgb_pixel_to_yuv(r: u8, g: u8, b: u8) -> (u8, u8, u8) {
    let (ri, gi, bi) = (r as i32, g as i32, b as i32);
    let y = (77 * ri + 150 * gi + 29 * bi) >> 8;
    let u = ((-43 * ri - 85 * gi + 128 * bi) >> 8) + 128;
    let v = ((128 * ri - 107 * gi - 21 * bi) >> 8) + 128;
    (clamp_u8(y), clamp_u8(u), clamp_u8(v))
}

fn rgb24_to_yuyv(rgb: &[u8], w: usize, h: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(w * h * 2);
    for row in 0..h {
        let base = row * w * 3;
        let mut x = 0;
        while x < w {
            let (r0, g0, b0) = if base + x * 3 + 2 < rgb.len() {
                (
                    rgb[base + x * 3],
                    rgb[base + x * 3 + 1],
                    rgb[base + x * 3 + 2],
                )
            } else {
                (0, 0, 0)
            };
            let (r1, g1, b1) = if x + 1 < w && base + (x + 1) * 3 + 2 < rgb.len() {
                (
                    rgb[base + (x + 1) * 3],
                    rgb[base + (x + 1) * 3 + 1],
                    rgb[base + (x + 1) * 3 + 2],
                )
            } else {
                (r0, g0, b0)
            };
            let (y0, _, _) = rgb_pixel_to_yuv(r0, g0, b0);
            let (y1, _, _) = rgb_pixel_to_yuv(r1, g1, b1);
            let (_, u0, v0) = rgb_pixel_to_yuv(r0, g0, b0);
            let (_, u1, v1) = rgb_pixel_to_yuv(r1, g1, b1);
            let u = ((u0 as u16 + u1 as u16) / 2) as u8;
            let v = ((v0 as u16 + v1 as u16) / 2) as u8;
            out.extend_from_slice(&[y0, u, y1, v]);
            x += 2;
        }
    }
    out
}

fn l8_to_yuyv(luma: &[u8], w: usize, h: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(w * h * 2);
    for row in 0..h {
        let base = row * w;
        let mut x = 0;
        while x < w {
            let y0 = *luma.get(base + x).unwrap_or(&16);
            let y1 = if x + 1 < w {
                *luma.get(base + x + 1).unwrap_or(&16)
            } else {
                y0
            };
            out.extend_from_slice(&[y0, 128, y1, 128]);
            x += 2;
        }
    }
    out
}

pub fn decode_jpeg_to_rgb(jpeg: &[u8]) -> Result<(usize, usize, Vec<u8>)> {
    let mut decoder = jpeg_decoder::Decoder::new(jpeg);
    let pixels = decoder.decode().context("decode JPEG frame")?;
    let info = decoder.info().context("JPEG info missing")?;
    let w = info.width as usize;
    let h = info.height as usize;
    let rgb = match info.pixel_format {
        PixelFormat::RGB24 => pixels,
        PixelFormat::L8 => {
            let mut out = Vec::with_capacity(w * h * 3);
            for v in pixels {
                out.extend_from_slice(&[v, v, v]);
            }
            out
        }
        PixelFormat::CMYK32 => {
            let mut out = Vec::with_capacity(w * h * 3);
            for px in pixels.chunks_exact(4) {
                let c = px[0] as u16;
                let m = px[1] as u16;
                let y = px[2] as u16;
                let k = px[3] as u16;
                let r = 255u16.saturating_sub((c + k).min(255));
                let g = 255u16.saturating_sub((m + k).min(255));
                let b = 255u16.saturating_sub((y + k).min(255));
                out.extend_from_slice(&[r as u8, g as u8, b as u8]);
            }
            out
        }
        PixelFormat::L16 => bail!("unsupported 16-bit grayscale JPEG frame"),
    };
    Ok((w, h, rgb))
}

pub fn decode_jpeg_to_yuyv(jpeg: &[u8]) -> Result<(u32, u32, Vec<u8>)> {
    let mut decoder = jpeg_decoder::Decoder::new(jpeg);
    let pixels = decoder.decode().context("decode JPEG frame")?;
    let info = decoder.info().context("JPEG info missing")?;
    let w = info.width as usize;
    let h = info.height as usize;
    let yuyv = match info.pixel_format {
        PixelFormat::RGB24 => rgb24_to_yuyv(&pixels, w, h),
        PixelFormat::L8 => l8_to_yuyv(&pixels, w, h),
        PixelFormat::CMYK32 => {
            let (_, _, rgb) = decode_jpeg_to_rgb(jpeg)?;
            rgb24_to_yuyv(&rgb, w, h)
        }
        PixelFormat::L16 => bail!("unsupported 16-bit grayscale JPEG frame"),
    };
    Ok((w as u32, h as u32, yuyv))
}

/// Nearest-neighbour scale + letterbox RGB24 into dst_w x dst_h (black bars).
fn scale_rgb_letterbox(src: &[u8], sw: usize, sh: usize, dw: usize, dh: usize) -> Vec<u8> {
    if sw == dw && sh == dh {
        return src.to_vec();
    }
    let mut out = vec![0u8; dw * dh * 3];
    if sw == 0 || sh == 0 {
        return out;
    }
    let scale = (dw as f64 / sw as f64).min(dh as f64 / sh as f64);
    let ow = ((sw as f64 * scale).round() as usize).max(1).min(dw);
    let oh = ((sh as f64 * scale).round() as usize).max(1).min(dh);
    let ox = (dw - ow) / 2;
    let oy = (dh - oh) / 2;
    for y in 0..oh {
        let sy = ((y as f64 / scale) as usize).min(sh - 1);
        for x in 0..ow {
            let sx = ((x as f64 / scale) as usize).min(sw - 1);
            let si = (sy * sw + sx) * 3;
            let di = ((oy + y) * dw + (ox + x)) * 3;
            if si + 2 < src.len() {
                out[di] = src[si];
                out[di + 1] = src[si + 1];
                out[di + 2] = src[si + 2];
            }
        }
    }
    out
}

enum OutFormat {
    Yuyv,
    Mjpeg,
}

pub struct Webcam {
    width: u32,
    height: u32,
    format: OutFormat,
    stream: MmapStream<'static>,
    _device: &'static Device,
    frames: u64,
}

impl Webcam {
    pub fn open(path: &str, width: u32, height: u32) -> Result<Self> {
        let device = Device::with_path(path).map_err(|e| anyhow::anyhow!(
            "open V4L2 output device {path}: {e}. If a browser is holding/exhausting v4l2loopback handles (max_openers), close camera tabs or restart LibreWolf/Firefox, then start live-view again."
        ))?;
        let device: &'static Device = Box::leak(Box::new(device));

        let mut fmt = Format::new(width, height, FourCC::new(b"YUYV"));
        fmt.field_order = FieldOrder::Progressive;
        fmt.stride = width * 2;
        fmt.size = width * height * 2;

        let actual = match Output::set_format(device, &fmt) {
            Ok(a) => a,
            Err(e) => {
                eprintln!(
                    "warning: could not set YUYV on {path} ({e}); using current device format"
                );
                Output::format(device).with_context(|| format!("query format on {path}"))?
            }
        };
        let (out_fmt, out_w, out_h) = if actual.fourcc == FourCC::new(b"YUYV") {
            (OutFormat::Yuyv, actual.width, actual.height)
        } else if actual.fourcc == FourCC::new(b"MJPG") {
            // Browser already opened the loopback in MJPEG mode (common with default
            // v4l2loopback settings); adapt to its format instead of failing.
            eprintln!(
                "warning: {path} is locked to MJPG {}x{}; scaling live frames to that format",
                actual.width, actual.height
            );
            (OutFormat::Mjpeg, actual.width, actual.height)
        } else {
            bail!(
                "{path} has unsupported pixel format {} ({})",
                actual.fourcc,
                actual.width
            );
        };

        let stream = MmapStream::with_buffers(device, Type::VideoOutput, 4)
            .with_context(|| format!("allocate V4L2 output buffers on {path}"))?;
        match out_fmt {
            OutFormat::Yuyv => println!("Virtual webcam: {path} YUYV {}x{}", out_w, out_h),
            OutFormat::Mjpeg => println!("Virtual webcam: {path} MJPG {}x{}", out_w, out_h),
        }
        Ok(Self {
            width: out_w,
            height: out_h,
            format: out_fmt,
            stream,
            _device: device,
            frames: 0,
        })
    }

    pub fn frames(&self) -> u64 {
        self.frames
    }

    pub fn write_jpeg(&mut self, jpeg: &[u8]) -> Result<()> {
        let (sw, sh, rgb) = decode_jpeg_to_rgb(jpeg)?;
        let scaled = scale_rgb_letterbox(&rgb, sw, sh, self.width as usize, self.height as usize);
        match self.format {
            OutFormat::Yuyv => {
                let yuyv = rgb24_to_yuyv(&scaled, self.width as usize, self.height as usize);
                self.write_yuyv(&yuyv)
            }
            OutFormat::Mjpeg => {
                let mut out = Vec::new();
                let enc = jpeg_encoder::Encoder::new(&mut out, 80);
                enc.encode(
                    &scaled,
                    self.width as u16,
                    self.height as u16,
                    jpeg_encoder::ColorType::Rgb,
                )
                .context("encode MJPEG webcam frame")?;
                self.write_compressed(&out)
            }
        }
    }

    pub fn write_yuyv(&mut self, yuyv: &[u8]) -> Result<()> {
        let expected = (self.width as usize) * (self.height as usize) * 2;
        if yuyv.len() < expected {
            bail!("YUYV frame too short: {} < {}", yuyv.len(), expected);
        }
        self.write_compressed(&yuyv[..expected])
    }

    fn write_compressed(&mut self, data: &[u8]) -> Result<()> {
        let (buf, meta) =
            OutputStream::next(&mut self.stream).context("dequeue V4L2 output buffer")?;
        if buf.len() < data.len() {
            bail!(
                "V4L2 output buffer too small: {} < {}",
                buf.len(),
                data.len()
            );
        }
        buf[..data.len()].copy_from_slice(data);
        meta.field = 0;
        meta.bytesused = data.len() as u32;
        self.frames += 1;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yuyv_pair_conversion() {
        let rgb = [0u8, 0, 0, 255, 255, 255];
        let y = rgb24_to_yuyv(&rgb, 2, 1);
        assert_eq!(y.len(), 4);
        assert_eq!(y[0], 0);
        assert_eq!(y[2], 255);
        assert_eq!(y[1], 128);
        assert_eq!(y[3], 128);
    }

    #[test]
    fn yuyv_odd_width_repeats_last_pixel() {
        let rgb = [255u8, 0, 0];
        let y = rgb24_to_yuyv(&rgb, 1, 1);
        assert_eq!(y.len(), 4);
        assert_eq!(y[0], y[2]);
    }
}

#[derive(Clone)]
pub struct RgbFrame {
    pub width: usize,
    pub height: usize,
    pub rgb: Vec<u8>,
}

fn scaled_rgb_for_target(latest: Option<&RgbFrame>, dw: usize, dh: usize) -> Vec<u8> {
    match latest {
        Some(f) => scale_rgb_letterbox(&f.rgb, f.width, f.height, dw, dh),
        None => vec![0u8; dw * dh * 3],
    }
}

/// Fill a PipeWire virtual-camera frame from the latest decoded RGB frame.
/// Supports every packed format offered by pipewire-vircam.
pub fn fill_pipewire_frame(
    frame: &mut pipewire_vircam::Frame,
    neg: &pipewire_vircam::Negotiated,
    latest: Option<&RgbFrame>,
) {
    let w = neg.width as usize;
    let h = neg.height as usize;
    let stride = neg.stride as usize;
    let rgb = scaled_rgb_for_target(latest, w, h);
    let plane = &mut frame.planes[0];
    let need = stride.saturating_mul(h);
    if plane.data.len() < need {
        return;
    }
    // clear whole plane first (including stride padding)
    plane.data[..need].fill(0);
    let bpp = match frame.format {
        pipewire_vircam::Format::Rgba
        | pipewire_vircam::Format::Bgra
        | pipewire_vircam::Format::Bgrx
        | pipewire_vircam::Format::Rgbx => 4usize,
        pipewire_vircam::Format::Bgr | pipewire_vircam::Format::Rgb => 3usize,
        pipewire_vircam::Format::Yuy2 | pipewire_vircam::Format::Uvyvy => 2usize,
        pipewire_vircam::Format::Grey => 1usize,
        _ => 4usize,
    };
    for y in 0..h {
        let row_off = y * stride;
        let src_row = y * w * 3;
        match frame.format {
            pipewire_vircam::Format::Rgba => {
                for x in 0..w {
                    let si = src_row + x * 3;
                    let di = row_off + x * bpp;
                    plane.data[di] = rgb[si];
                    plane.data[di + 1] = rgb[si + 1];
                    plane.data[di + 2] = rgb[si + 2];
                    plane.data[di + 3] = 255;
                }
            }
            pipewire_vircam::Format::Bgra => {
                for x in 0..w {
                    let si = src_row + x * 3;
                    let di = row_off + x * bpp;
                    plane.data[di] = rgb[si + 2];
                    plane.data[di + 1] = rgb[si + 1];
                    plane.data[di + 2] = rgb[si];
                    plane.data[di + 3] = 255;
                }
            }
            pipewire_vircam::Format::Bgrx => {
                for x in 0..w {
                    let si = src_row + x * 3;
                    let di = row_off + x * bpp;
                    plane.data[di] = rgb[si + 2];
                    plane.data[di + 1] = rgb[si + 1];
                    plane.data[di + 2] = rgb[si];
                    plane.data[di + 3] = 0;
                }
            }
            pipewire_vircam::Format::Rgbx => {
                for x in 0..w {
                    let si = src_row + x * 3;
                    let di = row_off + x * bpp;
                    plane.data[di] = rgb[si];
                    plane.data[di + 1] = rgb[si + 1];
                    plane.data[di + 2] = rgb[si + 2];
                    plane.data[di + 3] = 0;
                }
            }
            pipewire_vircam::Format::Bgr => {
                for x in 0..w {
                    let si = src_row + x * 3;
                    let di = row_off + x * bpp;
                    plane.data[di] = rgb[si + 2];
                    plane.data[di + 1] = rgb[si + 1];
                    plane.data[di + 2] = rgb[si];
                }
            }
            pipewire_vircam::Format::Rgb => {
                plane.data[row_off..row_off + w * 3]
                    .copy_from_slice(&rgb[src_row..src_row + w * 3]);
            }
            pipewire_vircam::Format::Yuy2 | pipewire_vircam::Format::Uvyvy => {
                let yuyv = rgb24_to_yuyv(&rgb[src_row..src_row + w * 3], w, 1);
                for x in 0..w / 2 {
                    let si = x * 4;
                    let di = row_off + x * 4;
                    if matches!(frame.format, pipewire_vircam::Format::Yuy2) {
                        plane.data[di] = yuyv[si];
                        plane.data[di + 1] = yuyv[si + 1];
                        plane.data[di + 2] = yuyv[si + 2];
                        plane.data[di + 3] = yuyv[si + 3];
                    } else {
                        plane.data[di] = yuyv[si + 1];
                        plane.data[di + 1] = yuyv[si];
                        plane.data[di + 2] = yuyv[si + 3];
                        plane.data[di + 3] = yuyv[si + 2];
                    }
                }
                if w % 2 == 1 {
                    let x = w - 1;
                    let si = (x / 2) * 4;
                    let di = row_off + (x / 2) * 4;
                    plane.data[di] = yuyv[si];
                    plane.data[di + 1] = yuyv[si + 1];
                    plane.data[di + 2] = yuyv[si];
                    plane.data[di + 3] = yuyv[si + 3];
                }
            }
            pipewire_vircam::Format::Grey => {
                for x in 0..w {
                    let si = src_row + x * 3;
                    let (yv, _, _) = rgb_pixel_to_yuv(rgb[si], rgb[si + 1], rgb[si + 2]);
                    plane.data[row_off + x] = yv;
                }
            }
            _ => {}
        }
    }
}
