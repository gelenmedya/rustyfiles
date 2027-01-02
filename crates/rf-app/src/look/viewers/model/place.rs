//! Where a part of a scene stands: a 3 x 3 matrix and a shift. In f64, because a chain of parts multiplies its rounding errors.

pub type Vec3 = [f64; 3];

#[derive(Clone, Copy, Debug)]
pub struct Place {
    /// Rows.
    pub m: [Vec3; 3],
    pub t: Vec3,
}

impl Place {
    pub const HERE: Place = Place::scale([1.; 3]);

    pub const fn scale(s: Vec3) -> Place {
        Place { m: [[s[0], 0., 0.], [0., s[1], 0.], [0., 0., s[2]]], t: [0.; 3] }
    }

    pub fn shift(t: Vec3) -> Place {
        Place { t, ..Place::HERE }
    }

    /// Degrees around the three axes, the first of `order` turned first.
    pub fn turn(degrees: Vec3, order: [usize; 3]) -> Place {
        order.into_iter().fold(Place::HERE, |done, axis| {
            let (s, c) = degrees[axis].to_radians().sin_cos();
            let (a, b) = ((axis + 1) % 3, (axis + 2) % 3);
            let mut one = Place::HERE;
            one.m[a][a] = c;
            one.m[a][b] = -s;
            one.m[b][a] = s;
            one.m[b][b] = c;
            one.of(&done)
        })
    }

    /// This place around another one: `inner` is applied to a point first.
    pub fn of(&self, inner: &Place) -> Place {
        let column = |k: usize| self.direction([inner.m[0][k], inner.m[1][k], inner.m[2][k]]);
        let (x, y, z) = (column(0), column(1), column(2));
        Place { m: std::array::from_fn(|r| [x[r], y[r], z[r]]), t: self.point(inner.t) }
    }

    /// The matrix alone, turned over its diagonal: for a pure turn that is the turn back.
    pub fn turned_back(&self) -> Place {
        Place { m: std::array::from_fn(|r| std::array::from_fn(|c| self.m[c][r])), t: [0.; 3] }
    }

    /// For the directions a surface faces: a stretched part leans them the other way (the cofactors of the matrix).
    pub fn facing(&self) -> Place {
        let [a, b, c] = self.m;
        let cross = |u: Vec3, v: Vec3| [u[1]*v[2]-u[2]*v[1], u[2]*v[0]-u[0]*v[2], u[0]*v[1]-u[1]*v[0]];
        Place { m: [cross(b,c), cross(c,a), cross(a,b)], t: [0.; 3] }
    }

    pub fn direction(&self, p: Vec3) -> Vec3 {
        self.m.map(|r| r[0] * p[0] + r[1] * p[1] + r[2] * p[2])
    }

    pub fn point(&self, p: Vec3) -> Vec3 {
        let d = self.direction(p);
        [d[0] + self.t[0], d[1] + self.t[1], d[2] + self.t[2]]
    }
}
