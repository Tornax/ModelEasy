//! Lienzo en color lineal con z-buffer.

#[derive(Clone)]
pub struct Canvas {
    pub width: u32,
    pub height: u32,
    /// Color lineal RGB.
    pub pixels: Vec<[f32; 3]>,
    pub depth: Vec<f32>,
}

impl Canvas {
    pub fn new(width: u32, height: u32, color: [f32; 3]) -> Canvas {
        let n = (width * height) as usize;
        Canvas {
            width,
            height,
            pixels: vec![color; n],
            depth: vec![f32::INFINITY; n],
        }
    }

    #[inline]
    pub fn index(&self, x: i32, y: i32) -> Option<usize> {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            None
        } else {
            Some(y as usize * self.width as usize + x as usize)
        }
    }

    #[inline]
    pub fn blend(&mut self, x: i32, y: i32, color: [f32; 3], alpha: f32) {
        if let Some(i) = self.index(x, y) {
            let p = &mut self.pixels[i];
            for c in 0..3 {
                p[c] += (color[c] - p[c]) * alpha;
            }
        }
    }

    /// Reduce a la mitad promediando bloques de 2×2 (antialiasing).
    pub fn downsample2(&self) -> Canvas {
        let (w, h) = (self.width / 2, self.height / 2);
        let mut out = Canvas::new(w, h, [0.0; 3]);
        for y in 0..h {
            for x in 0..w {
                let mut acc = [0.0f32; 3];
                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    let p = self.pixels[((y * 2 + dy) * self.width + x * 2 + dx) as usize];
                    for c in 0..3 {
                        acc[c] += p[c] * 0.25;
                    }
                }
                out.pixels[(y * w + x) as usize] = acc;
            }
        }
        out
    }

    /// Copia otro lienzo en (x, y).
    pub fn paste(&mut self, other: &Canvas, x: u32, y: u32) {
        for row in 0..other.height {
            for col in 0..other.width {
                if let Some(i) = self.index((x + col) as i32, (y + row) as i32) {
                    self.pixels[i] = other.pixels[(row * other.width + col) as usize];
                }
            }
        }
    }

    pub fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: [f32; 3], alpha: f32) {
        for yy in y..y + h {
            for xx in x..x + w {
                self.blend(xx, yy, color, alpha);
            }
        }
    }

    /// Línea 2D sin profundidad (Xiaolin Wu simplificado: muestreo denso).
    pub fn line(&mut self, a: [f32; 2], b: [f32; 2], color: [f32; 3], alpha: f32) {
        let len = ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2)).sqrt();
        let steps = len.ceil().max(1.0) as i32;
        for i in 0..=steps {
            let t = i as f32 / steps as f32;
            let x = a[0] + (b[0] - a[0]) * t;
            let y = a[1] + (b[1] - a[1]) * t;
            self.blend(x.round() as i32, y.round() as i32, color, alpha);
        }
    }
}
