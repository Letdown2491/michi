//! Site icons, as WebKit finds them in each page.

use wpe_webkit_sys as wk;

use crate::page::Page;

/// A site icon: `width` × `height` pixels, BGRA with straight alpha.
#[derive(Clone)]
pub struct Icon {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

impl Page {
    /// Changes whenever WebKit replaces the page's icons, so callers can
    /// tell when to call [`Page::icon`] again.
    pub fn icons_version(&self) -> usize {
        unsafe { wk::webkit_web_view_get_page_icons(self.web_view) as usize }
    }

    /// The page's icon, if it has one yet. Icons usually arrive after the
    /// page itself has loaded.
    pub fn icon(&self) -> Option<Icon> {
        let list = unsafe { wk::webkit_web_view_get_page_icons(self.web_view) };
        if list.is_null() {
            return None;
        }
        unsafe { best_icon(list) }
    }
}

/// The smallest icon at least 32 pixels wide, or else the largest.
unsafe fn best_icon(list: *mut wk::WebKitImageList) -> Option<Icon> {
    let count = unsafe { wk::webkit_image_list_get_length(list) };
    let images: Vec<*mut wk::WebKitImage> =
        (0..count).map(|i| unsafe { wk::webkit_image_list_get(list, i) }).filter(|i| !i.is_null()).collect();
    let width = |image: &*mut wk::WebKitImage| unsafe { wk::webkit_image_get_width(*image) };
    let image = images
        .iter()
        .filter(|image| width(image) >= 32)
        .min_by_key(|image| width(image))
        .or_else(|| images.iter().max_by_key(|image| width(image)))?;
    unsafe { to_icon(*image) }
}

unsafe fn to_icon(image: *mut wk::WebKitImage) -> Option<Icon> {
    unsafe {
        let width = wk::webkit_image_get_width(image).max(0) as usize;
        let height = wk::webkit_image_get_height(image).max(0) as usize;
        let stride = wk::webkit_image_get_stride(image) as usize;
        let bytes = wk::webkit_image_as_bytes(image);
        if bytes.is_null() || width == 0 || height == 0 || stride < width * 4 {
            return None;
        }
        let mut size = 0;
        let data = glib_sys::g_bytes_get_data(bytes, &mut size) as *const u8;
        if data.is_null() || size < stride * height {
            return None;
        }
        let data = std::slice::from_raw_parts(data, size);
        let mut bgra = Vec::with_capacity(width * height * 4);
        for row in data.chunks(stride).take(height) {
            for pixel in row[..width * 4].as_chunks::<4>().0 {
                bgra.extend_from_slice(&unpremultiply(pixel));
            }
        }
        Some(Icon { width: width as u32, height: height as u32, bgra })
    }
}

fn unpremultiply(pixel: &[u8]) -> [u8; 4] {
    let alpha = pixel[3] as u32;
    if alpha == 0 || alpha == 255 {
        return [pixel[0], pixel[1], pixel[2], pixel[3]];
    }
    let channel = |c: u8| ((c as u32 * 255 + alpha / 2) / alpha).min(255) as u8;
    [channel(pixel[0]), channel(pixel[1]), channel(pixel[2]), pixel[3]]
}

#[cfg(test)]
mod tests {
    use super::unpremultiply;

    #[test]
    fn unpremultiplies() {
        assert_eq!(unpremultiply(&[64, 32, 0, 128]), [128, 64, 0, 128]);
        assert_eq!(unpremultiply(&[1, 2, 3, 255]), [1, 2, 3, 255]);
        assert_eq!(unpremultiply(&[0, 0, 0, 0]), [0, 0, 0, 0]);
    }
}
