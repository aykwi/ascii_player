//! Rasterize a small RGB grid using glyph masks computed once per job.
use ab_glyph::{Font, FontArc, PxScale, ScaleFont, point};
use anyhow::{Context, Result, ensure};

const RAMP: &[u8] = b" .:-=+*#%@";

pub struct AsciiRasterizer {
    pub width: u32,
    pub height: u32,
    pub columns: u32,
    pub rows: u32,
    cell_width: u32,
    cell_height: u32,
    masks: Vec<Vec<u8>>,
}

impl AsciiRasterizer {
    pub fn new(width: u32, height: u32, cw: u32, ch: u32, font_size: f32) -> Result<Self> {
        ensure!(width > 0 && height > 0, "У видео нулевой размер кадра");
        let font = FontArc::try_from_slice(bevy::text::DEFAULT_FONT_DATA)
            .context("Не удалось загрузить встроенный моноширинный шрифт")?;
        // Fit the common glyph bounds as a group, preserving punctuation baselines.
        let measure = |size: f32| {
            let scaled = font.as_scaled(size);
            let mut top = 0.0_f32;
            let mut bottom = 0.0_f32;
            for &c in RAMP {
                if let Some(g) = font.outline_glyph(scaled.scaled_glyph(c as char)) {
                    let b = g.px_bounds();
                    top = top.min(b.min.y);
                    bottom = bottom.max(b.max.y);
                }
            }
            (scaled.h_advance(font.glyph_id('@')), top, bottom)
        };
        let (advance, top, bottom) = measure(font_size);
        let fit = (cw as f32 / advance)
            .min(ch as f32 / (bottom - top).max(1.0))
            .min(1.0);
        let size = font_size * fit;
        let (advance, top, bottom) = measure(size);
        let baseline = (ch as f32 - (bottom - top)) / 2.0 - top;
        let mut masks = Vec::new();
        for &c in RAMP {
            let mut mask = vec![0_u8; (cw * ch) as usize];
            let glyph = font.glyph_id(c as char).with_scale_and_position(
                PxScale::from(size),
                point((cw as f32 - advance) / 2.0, baseline),
            );
            if let Some(outline) = font.outline_glyph(glyph) {
                let bounds = outline.px_bounds();
                outline.draw(|x, y, coverage| {
                    let x = x as i32 + bounds.min.x as i32;
                    let y = y as i32 + bounds.min.y as i32;
                    if x >= 0 && y >= 0 && x < cw as i32 && y < ch as i32 {
                        mask[(y as u32 * cw + x as u32) as usize] =
                            (coverage * 255.0).round() as u8;
                    }
                });
            }
            masks.push(mask);
        }
        // Preserve the visual ordering even when the font/cell size changes.
        masks.sort_by_key(|mask| mask.iter().map(|&x| x as u64).sum::<u64>());
        Ok(Self {
            width,
            height,
            columns: (width / cw).max(1),
            rows: (height / ch).max(1),
            cell_width: cw,
            cell_height: ch,
            masks,
        })
    }

    pub fn rasterize(&self, grid: &[u8]) -> Result<Vec<u8>> {
        ensure!(
            grid.len() == (self.columns * self.rows * 3) as usize,
            "Некорректный размер сетки символов"
        );
        let mut rgba = vec![0_u8; self.width as usize * self.height as usize * 4];
        for p in rgba.chunks_exact_mut(4) {
            p[3] = 255;
        }
        let offset_x = self.width.saturating_sub(self.columns * self.cell_width) / 2;
        let offset_y = self.height.saturating_sub(self.rows * self.cell_height) / 2;
        for row in 0..self.rows {
            for column in 0..self.columns {
                let src = ((row * self.columns + column) * 3) as usize;
                let color = &grid[src..src + 3];
                let luma =
                    (54 * color[0] as usize + 183 * color[1] as usize + 19 * color[2] as usize)
                        >> 8;
                let mask = &self.masks[luma * (self.masks.len() - 1) / 255];
                for y in 0..self.cell_height {
                    let py = offset_y + row * self.cell_height + y;
                    if py >= self.height {
                        break;
                    }
                    for x in 0..self.cell_width {
                        let px = offset_x + column * self.cell_width + x;
                        if px >= self.width {
                            break;
                        }
                        let coverage = mask[(y * self.cell_width + x) as usize];
                        if coverage == 0 {
                            continue;
                        }
                        let dst = ((py * self.width + px) * 4) as usize;
                        // Let the GPU blend glyph coverage in linear light. Multiplying
                        // sRGB bytes here would make antialiased edges too dark.
                        rgba[dst..dst + 3].copy_from_slice(color);
                        rgba[dst + 3] = coverage;
                    }
                }
            }
        }
        Ok(rgba)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raster_handles_partial_cells_and_keeps_black_opaque() {
        let r = AsciiRasterizer::new(23, 25, 9, 12, 16.0).unwrap();
        assert_eq!((r.columns, r.rows), (2, 2));
        let black = r.rasterize(&[0; 12]).unwrap();
        assert_eq!(black.len(), 23 * 25 * 4);
        assert!(black.chunks_exact(4).all(|p| p == [0, 0, 0, 255]));
        let white = r.rasterize(&[255; 12]).unwrap();
        assert!(white.chunks_exact(4).any(|p| p[0] > 0));
    }

    #[test]
    fn tiny_video_does_not_write_outside_buffer() {
        let r = AsciiRasterizer::new(3, 2, 9, 12, 16.0).unwrap();
        assert_eq!(r.rasterize(&[255; 3]).unwrap().len(), 24);
    }
}
