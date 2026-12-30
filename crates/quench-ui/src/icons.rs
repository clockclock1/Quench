//! Centralized monochrome Lucide SVG icon builders for `quench-ui`.
//!
//! Zero color Unicode emojis are permitted anywhere in the UI; every icon goes through these
//! typed helpers so size and semantic ink colour stay consistent across Warm Dark and Warm Light.

use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::{Hsla, Image, ImageFormat, Styled as _, StyledImage as _, img, px};

const BRAND_ICON_PNG: &[u8] = include_bytes!("../assets/quench-brand.png");

/// Cached GPUI image handle for the embedded Quench brand icon (`图标1225.png`).
pub fn brand_icon_image() -> Arc<Image> {
    thread_local! {
        static BRAND: Arc<Image> = Arc::new(Image::from_bytes(
            ImageFormat::Png,
            BRAND_ICON_PNG.to_vec(),
        ));
    }
    BRAND.with(Arc::clone)
}

/// Typed monochrome icon constructors backed by `gpui-kit-assets`.
pub struct Icons;

impl Icons {
    fn build(name: IconName, size: f32, color: Hsla) -> Icon {
        Icon::new(name).size(px(size)).text_color(color)
    }

    /// Minimal brand / sparkle mark used in previews and secondary chrome.
    pub fn brand(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::Sparkles, size, color)
    }

    /// Full-color embedded Quench brand logo mark (`Q>` rounded squircle).
    pub fn brand_mark(size: f32) -> impl gpui_kit::IntoElement {
        img(brand_icon_image())
            .w(px(size))
            .h(px(size))
            .flex_none()
            .object_fit(gpui_kit::ObjectFit::Contain)
    }

    /// Left sidebar collapse / expand icon.
    pub fn sidebar(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::PanelLeft, size, color)
    }

    /// Right Worktree & Files inspector drawer toggle icon.
    pub fn panel_right(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::PanelRight, size, color)
    }

    /// New chat / add action icon.
    pub fn plus(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::Plus, size, color)
    }

    /// Conversation bubble icon.
    pub fn chat(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::MessageSquare, size, color)
    }

    /// Message bubble with a plus for starting a new task.
    pub fn new_task(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::MessageSquarePlus, size, color)
    }

    /// Git worktree branch icon.
    pub fn branch(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::GitBranch, size, color)
    }

    /// Create worktree branch icon.
    pub fn branch_plus(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::GitBranchPlus, size, color)
    }

    /// Settings gear icon.
    pub fn settings(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::Settings, size, color)
    }

    /// Command palette / session search icon.
    pub fn search(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::Search, size, color)
    }

    /// Workspace folder icon.
    pub fn folder(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::Folder, size, color)
    }

    /// Add project folder icon (`folder-plus`).
    pub fn folder_plus(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::FolderPlus, size, color)
    }

    /// Inline rename pencil icon.
    pub fn pencil(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::Pencil, size, color)
    }

    /// Delete trash icon.
    pub fn trash(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::Trash, size, color)
    }

    /// Close / dismiss icon.
    pub fn close(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::X, size, color)
    }

    /// Composer circular send arrow icon.
    pub fn send(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::ArrowUp, size, color)
    }

    /// Composer stop square icon.
    pub fn stop(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::Square, size, color)
    }

    /// Dropdown / expanded chevron icon.
    pub fn chevron_down(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::ChevronDown, size, color)
    }

    /// Collapsed chevron icon.
    pub fn chevron_right(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::ChevronRight, size, color)
    }

    /// Back / left chevron icon.
    pub fn chevron_left(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::ChevronLeft, size, color)
    }

    /// Open-in-editor jump icon.
    pub fn external_link(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::ExternalLink, size, color)
    }

    /// Copy-to-clipboard icon.
    pub fn copy(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::Copy, size, color)
    }

    /// Success / copied checkmark icon.
    pub fn check(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::Check, size, color)
    }

    /// Touched-files tab icon.
    pub fn files(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::Files, size, color)
    }

    /// Plain page icon without text lines.
    pub fn page(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::File, size, color)
    }

    /// Single-file icon.
    pub fn file(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::FileText, size, color)
    }

    /// Embedded terminal / run command icon.
    pub fn terminal(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::Terminal, size, color)
    }

    /// Pin session icon.
    pub fn pin(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::Pin, size, color)
    }

    /// Unpin session icon.
    pub fn pin_off(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::PinOff, size, color)
    }

    /// Sparkles / welcome emblem icon.
    pub fn sparkles(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::Sparkles, size, color)
    }

    /// Command palette / slash shortcut icon.
    pub fn command(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::Command, size, color)
    }

    /// Pending / running clock icon.
    pub fn clock(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::Clock, size, color)
    }

    /// Warning / approval alert icon.
    pub fn alert(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::CircleAlert, size, color)
    }

    /// Refresh / retrying icon.
    pub fn refresh(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::RefreshCw, size, color)
    }

    /// Scroll-to-bottom down arrow icon.
    pub fn arrow_down(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::ArrowDown, size, color)
    }

    /// Queue "move up" arrow icon.
    pub fn arrow_up(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::ArrowUp, size, color)
    }

    /// Agent mode bot icon.
    pub fn bot(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::Bot, size, color)
    }

    /// Plan mode compass icon.
    pub fn compass(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::Compass, size, color)
    }

    /// Goal mode target icon.
    pub fn target(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::Target, size, color)
    }

    /// Permission shield icon.
    pub fn shield(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::Shield, size, color)
    }

    /// Auto-approved shield checkmark icon.
    pub fn shield_check(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::ShieldCheck, size, color)
    }

    /// Fast / auto mode lightning icon.
    pub fn zap(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::Zap, size, color)
    }

    /// Language / globe icon.
    pub fn globe(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::Globe, size, color)
    }

    /// Export / download icon.
    pub fn download(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::Download, size, color)
    }

    /// Attachment paperclip icon.
    pub fn paperclip(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::Paperclip, size, color)
    }

    /// Queue / layers stack icon.
    pub fn layers(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::Layers, size, color)
    }

    /// Horizontal overflow / more actions (`⋯`) icon.
    pub fn ellipsis(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::Ellipsis, size, color)
    }

    /// Up chevron icon.
    pub fn chevron_up(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::ChevronUp, size, color)
    }

    /// Providers / compute icon.
    pub fn cpu(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::Cpu, size, color)
    }

    /// Appearance / theme palette icon.
    pub fn palette(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::Palette, size, color)
    }

    /// Tools / tuning sliders icon.
    pub fn settings_2(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::Settings2, size, color)
    }

    /// Editor / terminal box icon.
    pub fn square_terminal(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::SquareTerminal, size, color)
    }

    /// Regenerate / retry clockwise arrow icon.
    pub fn rotate_cw(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::RotateCw, size, color)
    }

    /// Open folder icon.
    pub fn folder_open(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::FolderOpen, size, color)
    }

    /// Skills / book icon.
    pub fn book_open(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::BookOpen, size, color)
    }

    /// Execute / run play icon.
    pub fn play(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::Play, size, color)
    }

    /// Revert / undo icon.
    pub fn undo(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::Undo2, size, color)
    }

    /// Completed circle-check icon.
    pub fn circle_check(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::CircleCheck, size, color)
    }

    /// Microphone icon for live voice input.
    pub fn mic(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::Mic, size, color)
    }

    /// Muted / active-stop microphone icon.
    pub fn mic_off(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::MicOff, size, color)
    }

    /// Rendered preview eye icon.
    pub fn eye(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::Eye, size, color)
    }

    /// Raw source code icon.
    pub fn code(size: f32, color: Hsla) -> Icon {
        Self::build(IconName::Code, size, color)
    }
}
