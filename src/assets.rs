use std::borrow::Cow;

use gpui_kit::assets::{Assets as DefaultAssets, icon_assets};
use gpui_kit::{AssetSource, Result, SharedString};

icon_assets!(
    ExtraIcons,
    [
        FolderPlus,
        Package,
        Save,
        ShieldAlert,
        Trash,
    ]
);

pub struct AppAssets {
    defaults: DefaultAssets,
    extra: ExtraIcons,
}

impl Default for AppAssets {
    fn default() -> Self {
        Self {
            defaults: DefaultAssets,
            extra: ExtraIcons,
        }
    }
}

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Ok(Some(bytes)) = self.extra.load(path) {
            return Ok(Some(bytes));
        }
        self.defaults.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut list = self.defaults.list(path).unwrap_or_default();
        if let Ok(extra_list) = self.extra.list(path) {
            for item in extra_list {
                if !list.contains(&item) {
                    list.push(item);
                }
            }
        }
        Ok(list)
    }
}
