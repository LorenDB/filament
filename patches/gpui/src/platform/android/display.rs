use crate::{Bounds, DisplayId, Pixels, PlatformDisplay, Size, point, px, size};
use anyhow::Result;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

#[derive(Debug)]
pub(crate) struct AndroidDisplay {
    bounds: Arc<Mutex<Size<Pixels>>>,
}

impl AndroidDisplay {
    pub fn new(size_dp: Size<Pixels>) -> Self {
        Self {
            bounds: Arc::new(Mutex::new(size_dp)),
        }
    }

    pub fn update_size(&self, size_dp: Size<Pixels>) {
        *self.bounds.lock().unwrap() = size_dp;
    }
}

impl PlatformDisplay for AndroidDisplay {
    fn id(&self) -> DisplayId {
        DisplayId(0)
    }

    fn uuid(&self) -> Result<Uuid> {
        Ok(Uuid::from_u128(0x416e_6472_6f69_6444_6973_706c_6179_0001))
    }

    fn bounds(&self) -> Bounds<Pixels> {
        let sz = *self.bounds.lock().unwrap();
        Bounds {
            origin: point(px(0.0), px(0.0)),
            size: size(sz.width, sz.height),
        }
    }
}
