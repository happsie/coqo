// SPDX-License-Identifier: Apache-2.0

//! The app: implements `shapes::Shape` for its own type, and uses std.

use std::collections::HashMap;

use shapes::{Circle, Shape, total_area};

/// A square, defined in this crate.
struct Square {
    side: f64,
}

impl Shape for Square {
    fn area(&self) -> f64 {
        self.side * self.side
    }
}

fn main() {
    let circle = Circle { radius: 1.0 };
    let square = Square { side: 2.0 };
    let mut areas: HashMap<String, f64> = HashMap::new();
    areas.insert(circle.name(), circle.area());
    areas.insert(square.name(), square.area());
    println!("{areas:?} {}", total_area(&[&circle, &square]));
}
