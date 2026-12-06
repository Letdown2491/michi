//! Site icons, as WebKit finds them in each page.

use glib_sys::gpointer;
use gobject_sys::GObject;
use wpe_webkit_sys as wk;

use crate::page::Page;
use crate::profile::Profile;

/// A site icon: `width` × `height` pixels, BGRA with straight alpha.
#[derive(Clone)]
pub struct Icon {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

impl Page {
    /// Changes whenever WebKit replaces the page's icons, so callers can
    /// tell when to call [`Page::icon`] again. Counted from WebKit's notice,
    /// as the icon list's address can be reused by the next list.
    pub fn icons_version(&self) -> usize {
        self.icons_changed.get()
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

type IconFound = Box<dyn FnOnce(Option<Icon>)>;

impl Profile {
    /// The icon WebKit kept from the last visit to `uri`, without loading
    /// the page: for tabs that come back without their pages.
    pub fn page_icon(&self, uri: &str, done: impl FnOnce(Option<Icon>) + 'static) {
        let uri = crate::c_string(uri);
        let done: Box<IconFound> = Box::new(Box::new(done));
        unsafe {
            let manager = wk::webkit_network_session_get_website_data_manager(self.session);
            let database = wk::webkit_website_data_manager_get_favicon_database(manager);
            if database.is_null() {
                return done(None);
            }
            wk::webkit_favicon_database_get_page_icons(
                database,
                uri.as_ptr(),
                std::ptr::null_mut(),
                Some(icon_found),
                Box::into_raw(done).cast(),
            );
        }
        crate::wake();
    }

    /// Forgets every page's icon, as History is cleared: the icon
    /// database lists the pages visited.
    pub fn clear_page_icons(&self) {
        unsafe {
            let manager = wk::webkit_network_session_get_website_data_manager(self.session);
            let database = wk::webkit_website_data_manager_get_favicon_database(manager);
            if !database.is_null() {
                wk::webkit_favicon_database_clear(database);
            }
        }
    }
}

unsafe extern "C" fn icon_found(source: *mut GObject, result: *mut gio_sys::GAsyncResult, data: gpointer) {
    let done = unsafe { Box::from_raw(data as *mut IconFound) };
    let mut error = std::ptr::null_mut();
    let list = unsafe { wk::webkit_favicon_database_get_page_icons_finish(source.cast(), result, &mut error) };
    if !error.is_null() {
        // Most often there's simply no icon kept for the page.
        unsafe { glib_sys::g_error_free(error) };
    }
    if list.is_null() {
        return done(None);
    }
    let icon = unsafe { best_icon(list) };
    unsafe { wk::webkit_image_list_unref(list) };
    done(icon);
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
