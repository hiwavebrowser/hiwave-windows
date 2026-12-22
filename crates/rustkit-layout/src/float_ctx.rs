use crate::Rect;
use rustkit_css::{Clear, Float};

/// Float exclusion area.
#[derive(Debug, Clone, Copy)]
pub struct FloatExclusion {
    pub rect: Rect,
    pub float_type: Float,
}

/// Float context for tracking float exclusions.
#[derive(Debug, Clone, Default)]
pub struct FloatContext {
    pub left_floats: Vec<FloatExclusion>,
    pub right_floats: Vec<FloatExclusion>,
}

impl FloatContext {
    /// Create a new empty float context.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a left float.
    pub fn add_left(&mut self, rect: Rect) {
        self.left_floats.push(FloatExclusion {
            rect,
            float_type: Float::Left,
        });
    }

    /// Add a right float.
    pub fn add_right(&mut self, rect: Rect) {
        self.right_floats.push(FloatExclusion {
            rect,
            float_type: Float::Right,
        });
    }

    /// Get available width at a given y position.
    pub fn available_width(&self, y: f32, container_width: f32) -> (f32, f32) {
        let mut left_edge: f32 = 0.0;
        let mut right_edge: f32 = container_width;

        for float in &self.left_floats {
            if y >= float.rect.y && y < float.rect.bottom() {
                left_edge = left_edge.max(float.rect.right());
            }
        }

        for float in &self.right_floats {
            if y >= float.rect.y && y < float.rect.bottom() {
                right_edge = right_edge.min(float.rect.x);
            }
        }

        (left_edge, right_edge)
    }

    /// Clear floats up to a given y position.
    pub fn clear(&mut self, clear: Clear) -> f32 {
        let mut clear_y: f32 = 0.0;

        match clear {
            Clear::Left => {
                for float in &self.left_floats {
                    clear_y = clear_y.max(float.rect.bottom());
                }
            }
            Clear::Right => {
                for float in &self.right_floats {
                    clear_y = clear_y.max(float.rect.bottom());
                }
            }
            Clear::Both => {
                for float in &self.left_floats {
                    clear_y = clear_y.max(float.rect.bottom());
                }
                for float in &self.right_floats {
                    clear_y = clear_y.max(float.rect.bottom());
                }
            }
            Clear::None => {}
        }

        clear_y
    }

    /// Get the clear position for all floats (bottom of lowest float).
    pub fn clear_all(&self) -> f32 {
        let mut clear_y: f32 = 0.0;
        for float in &self.left_floats {
            clear_y = clear_y.max(float.rect.bottom());
        }
        for float in &self.right_floats {
            clear_y = clear_y.max(float.rect.bottom());
        }
        clear_y
    }

    /// Find the best y position for a new float of the given size.
    ///
    /// This finds the highest position where the float can fit without
    /// overlapping existing floats.
    pub fn find_float_position(
        &self,
        float_type: Float,
        width: f32,
        height: f32,
        start_y: f32,
        container_width: f32,
    ) -> (f32, f32) {
        let is_left = match float_type {
            Float::Left => true,
            Float::Right => false,
            Float::None => return (0.0, start_y),
        };
        let place_x = |left_edge: f32, right_edge: f32| {
            if is_left { left_edge } else { right_edge - width }
        };
        let mut y = start_y;
        let mut iterations = 0;
        const MAX_ITERATIONS: usize = 1000; // Prevent infinite loops

        loop {
            if iterations >= MAX_ITERATIONS {
                break;
            }
            iterations += 1;

            let (left_edge, right_edge) = self.available_width(y, container_width);
            let available = right_edge - left_edge;

            if available >= width {
                // Check if this position works for the entire height of the float
                let mut fits = true;
                let mut check_y = y;
                while check_y < y + height {
                    let (l, r) = self.available_width(check_y, container_width);
                    if r - l < width {
                        fits = false;
                        // Move y past this obstruction
                        y = self.next_clear_y_after(check_y);
                        break;
                    }
                    check_y += 1.0; // Check in 1px increments
                }

                if fits {
                    return (place_x(left_edge, right_edge), y);
                }
            } else {
                // Not enough space, move down
                y = self.next_clear_y_after(y);
            }

            // If we've moved past all floats, we're done
            if y >= self.clear_all() {
                let (left_edge, right_edge) = self.available_width(y, container_width);
                return (place_x(left_edge, right_edge), y);
            }
        }

        // Fallback: place at clear position
        let (left_edge, right_edge) = self.available_width(self.clear_all(), container_width);
        (place_x(left_edge, right_edge), self.clear_all())
    }

    /// Find the next y position where a float ends.
    pub(crate) fn next_clear_y_after(&self, y: f32) -> f32 {
        let mut next_y = f32::MAX;

        for float in &self.left_floats {
            if float.rect.bottom() > y {
                next_y = next_y.min(float.rect.bottom());
            }
        }

        for float in &self.right_floats {
            if float.rect.bottom() > y {
                next_y = next_y.min(float.rect.bottom());
            }
        }

        if next_y == f32::MAX {
            y
        } else {
            next_y
        }
    }

    /// Get the available rectangle at a given y position for content.
    ///
    /// Returns (x, width) of the available space.
    pub fn available_rect(&self, y: f32, height: f32, container_width: f32) -> (f32, f32) {
        let mut min_left: f32 = 0.0;
        let mut max_right: f32 = container_width;

        // Check the entire height range
        let mut check_y = y;
        while check_y < y + height {
            let (left, right) = self.available_width(check_y, container_width);
            min_left = min_left.max(left);
            max_right = max_right.min(right);
            check_y += 1.0;
        }

        (min_left, (max_right - min_left).max(0.0))
    }

    /// Check if there are any active floats at the given y position.
    pub fn has_floats_at(&self, y: f32) -> bool {
        for float in &self.left_floats {
            if y >= float.rect.y && y < float.rect.bottom() {
                return true;
            }
        }
        for float in &self.right_floats {
            if y >= float.rect.y && y < float.rect.bottom() {
                return true;
            }
        }
        false
    }

    /// Check if a float of the given size fits at the specified position.
    pub fn float_fits(
        &self,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        container_width: f32,
    ) -> bool {
        // Check bounds
        if x < 0.0 || x + width > container_width {
            return false;
        }

        // Check against existing floats
        let float_rect = Rect {
            x,
            y,
            width,
            height,
        };

        for float in &self.left_floats {
            if rects_overlap(&float_rect, &float.rect) {
                return false;
            }
        }

        for float in &self.right_floats {
            if rects_overlap(&float_rect, &float.rect) {
                return false;
            }
        }

        true
    }

    /// Get all floats that overlap with the given y range.
    pub fn floats_in_range(&self, y_start: f32, y_end: f32) -> Vec<&FloatExclusion> {
        let mut result = Vec::new();

        for float in &self.left_floats {
            if float.rect.y < y_end && float.rect.bottom() > y_start {
                result.push(float);
            }
        }

        for float in &self.right_floats {
            if float.rect.y < y_end && float.rect.bottom() > y_start {
                result.push(float);
            }
        }

        result
    }

    /// Remove floats that are completely above the given y position.
    /// This can be used to clean up floats that are no longer relevant.
    pub fn remove_floats_above(&mut self, y: f32) {
        self.left_floats.retain(|f| f.rect.bottom() > y);
        self.right_floats.retain(|f| f.rect.bottom() > y);
    }

    /// Check if the context has any floats.
    pub fn is_empty(&self) -> bool {
        self.left_floats.is_empty() && self.right_floats.is_empty()
    }

    /// Get the total number of floats.
    pub fn float_count(&self) -> usize {
        self.left_floats.len() + self.right_floats.len()
    }

    /// The same floats with every rect moved by `(dx, dy)`: how a context
    /// changes coordinate space between a block and a descendant block
    /// that shares its formatting context.
    pub fn translated(&self, dx: f32, dy: f32) -> Self {
        let mv = |v: &Vec<FloatExclusion>| {
            v.iter()
                .map(|f| FloatExclusion {
                    rect: Rect::new(f.rect.x + dx, f.rect.y + dy, f.rect.width, f.rect.height),
                    float_type: f.float_type,
                })
                .collect()
        };
        Self {
            left_floats: mv(&self.left_floats),
            right_floats: mv(&self.right_floats),
        }
    }

    /// CSS 2.1 §9.5: the band `(left, width)` a line box of height `height`
    /// whose top is at `y` gets beside these floats, in the coordinates of
    /// a container `container_width` wide. The whole container when there
    /// are no floats.
    pub fn line_band(&self, y: f32, height: f32, container_width: f32) -> (f32, f32) {
        if self.is_empty() || y >= self.clear_all() {
            return (0.0, container_width);
        }
        self.available_rect(y, height.max(1.0), container_width)
    }
}

/// Check if two rectangles overlap.
pub(crate) fn rects_overlap(a: &Rect, b: &Rect) -> bool {
    a.x < b.right() && a.right() > b.x && a.y < b.bottom() && a.bottom() > b.y
}
