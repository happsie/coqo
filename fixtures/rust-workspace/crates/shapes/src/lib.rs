// SPDX-License-Identifier: Apache-2.0

//! Shapes: a trait with an implementation here and one in `app`.

/// Something with an area.
pub trait Shape {
    /// Its area.
    fn area(&self) -> f64;

    /// Its name.
    fn name(&self) -> String {
        String::from("shape")
    }
}

/// A circle.
#[derive(Debug, Clone, Copy)]
pub struct Circle {
    /// Its radius.
    pub radius: f64,
}

impl Shape for Circle {
    fn area(&self) -> f64 {
        std::f64::consts::PI * self.radius * self.radius
    }

    fn name(&self) -> String {
        "circle".to_owned()
    }
}

/// The total area of `shapes`.
pub fn total_area(shapes: &[&dyn Shape]) -> f64 {
    shapes.iter().map(|s| s.area()).sum()
}
