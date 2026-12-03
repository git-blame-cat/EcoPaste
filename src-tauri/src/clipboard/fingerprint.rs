//! 系统剪贴板的跨设备稳定语义指纹与本地写回抑制状态机。
//!
//! 数据库 `content_hash` 负责历史去重；本模块同时承担两项职责：
//! 1. 判断远端同步内容是否已等同于当前系统剪贴板语义内容，避免远程桌面或跨端重入重复写剪贴板；
//! 2. 统一管理本地手动复制/粘贴与同步自动写回的待确认令牌（带 TTL 兜底），在系统监听回调
//!    到达时按语义指纹（文本纯文本表示、图片解码像素、文件规范化路径）精准拦截自身写回回环。

use std::{
    collections::VecDeque,
    sync::Mutex,
    time::{Duration, Instant},
};

#[cfg(not(target_os = "android"))]
use std::sync::LazyLock;

#[cfg(not(target_os = "android"))]
use image::{imageops::FilterType, ImageReader, Rgba, RgbaImage};

use crate::db::models::{ClipboardItem, ClipboardKind, ClipboardSubKind};

const TEXT_DOMAIN: &[u8] = b"ecopaste-clipboard-text-v1\0";
#[cfg(not(target_os = "android"))]
const IMAGE_DOMAIN: &[u8] = b"ecopaste-clipboard-image-v1\0";
const FILES_DOMAIN: &[u8] = b"ecopaste-clipboard-files-v1\0";
#[cfg(not(target_os = "android"))]
const LOCAL_FILES_DOMAIN: &[u8] = b"ecopaste-clipboard-local-files-v1\0";
/// 登记的本地写回令牌有效时长：监听事件通常在毫秒级到达，给足冗余同时避免系统未发变更通知时吞掉后续真实复制。
const WRITEBACK_SUPPRESS_TTL: Duration = Duration::from_secs(2);
#[cfg(not(target_os = "android"))]
const PERCEPTUAL_HASH_COLUMNS: u32 = 16;
#[cfg(not(target_os = "android"))]
const PERCEPTUAL_HASH_ROWS: u32 = 16;
#[cfg(not(target_os = "android"))]
const PERCEPTUAL_SAMPLE_COUNT: usize =
    ((PERCEPTUAL_HASH_COLUMNS + 1) * PERCEPTUAL_HASH_ROWS) as usize;
#[cfg(not(target_os = "android"))]
const PERCEPTUAL_HASH_DISTANCE_LIMIT: u32 = 32;
#[cfg(not(target_os = "android"))]
const PERCEPTUAL_LUMA_MAE_LIMIT: u32 = 2;
#[cfg(not(target_os = "android"))]
const RECENT_SYNCED_IMAGE_LIMIT: usize = 8;
#[cfg(not(target_os = "android"))]
const RECENT_SYNCED_IMAGE_TTL: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardFingerprint {
    exact: String,
    #[cfg(not(target_os = "android"))]
    perceptual_image: Option<PerceptualImageFingerprint>,
}

#[cfg(not(target_os = "android"))]
#[derive(Debug, Clone, PartialEq, Eq)]
struct PerceptualImageFingerprint {
    width: u32,
    height: u32,
    difference_hash: [u64; 4],
    reduced_luma: [u8; PERCEPTUAL_SAMPLE_COUNT],
}

impl ClipboardFingerprint {
    /// Builds the canonical cross-device fingerprint for a plain-text clipboard value.
    pub fn from_text(text: &str) -> Self {
        Self::exact(hash_parts(TEXT_DOMAIN, [text.as_bytes()]))
    }

    /// 文本以纯文本表示为跨应用语义；HTML/RTF 被远程工具降级后仍视为同一内容。
    pub fn from_text_item(item: &ClipboardItem) -> Option<Self> {
        if item.kind != ClipboardKind::Text {
            return None;
        }
        let text = if matches!(
            item.sub_kind,
            Some(ClipboardSubKind::Html | ClipboardSubKind::Rtf)
        ) {
            item.search_text.as_deref().unwrap_or(&item.content)
        } else {
            &item.content
        };

        Some(Self::from_text(text))
    }

    /// 图片使用 RGBA 语义指纹；最多缓存 64 个字节摘要到指纹的映射，不保留原图或像素。
    /// 编码字节变化时重新解码，PNG/TIFF/DIB 重新编码仍按像素判等。
    #[cfg(not(target_os = "android"))]
    pub fn from_image_bytes(bytes: &[u8]) -> Option<Self> {
        static CACHE: LazyLock<Mutex<VecDeque<(blake3::Hash, ClipboardFingerprint)>>> =
            LazyLock::new(|| Mutex::new(VecDeque::new()));
        let key = blake3::hash(bytes);
        {
            let mut cache = CACHE.lock().expect("image fingerprint cache poisoned");
            if let Some(index) = cache.iter().position(|(digest, _)| *digest == key) {
                let entry = cache.remove(index)?;
                let fingerprint = entry.1.clone();
                cache.push_back(entry);
                return Some(fingerprint);
            }
        }
        let image = ImageReader::new(std::io::Cursor::new(bytes))
            .with_guessed_format()
            .ok()?
            .decode()
            .ok()?
            .to_rgba8();
        let width = image.width().to_le_bytes();
        let height = image.height().to_le_bytes();

        let fingerprint = Self {
            exact: hash_parts(
                IMAGE_DOMAIN,
                [width.as_slice(), height.as_slice(), image.as_raw()],
            ),
            perceptual_image: Some(PerceptualImageFingerprint::from_rgba(&image)),
        };
        let mut cache = CACHE.lock().expect("image fingerprint cache poisoned");
        if !cache.iter().any(|(digest, _)| *digest == key) {
            if cache.len() == 64 {
                cache.pop_front();
            }
            cache.push_back((key, fingerprint.clone()));
        }
        Some(fingerprint)
    }

    /// 文件卡片忽略绝对路径和选择顺序，保留逻辑名称、类型及内容指纹。
    pub fn from_file_entries(entries: &[FileEntryFingerprint]) -> Option<Self> {
        if entries.is_empty() {
            return None;
        }
        let mut entry_hashes = entries
            .iter()
            .map(FileEntryFingerprint::digest)
            .collect::<Vec<_>>();
        entry_hashes.sort_unstable_by(|left, right| left.as_bytes().cmp(right.as_bytes()));
        let mut hasher = blake3::Hasher::new();
        hasher.update(FILES_DOMAIN);
        for digest in entry_hashes {
            hasher.update(digest.as_bytes());
        }

        Some(Self::exact(hasher.finalize().to_hex().to_string()))
    }

    /// 本地文件剪贴板写回令牌：仅对路径列表做零文件 I/O 的规范化摘要，避免监听线程阻塞在大文件读取上。
    #[cfg(not(target_os = "android"))]
    pub fn local_files_suppression_token(content: &str) -> String {
        local_files_suppression_token_with_case(content, cfg!(target_os = "windows"))
    }

    /// 写回保护继续使用与监听端一致的字符串形式。
    pub fn as_str(&self) -> &str {
        &self.exact
    }

    fn exact(value: String) -> Self {
        Self {
            exact: value,
            #[cfg(not(target_os = "android"))]
            perceptual_image: None,
        }
    }
}

#[cfg(not(target_os = "android"))]
impl PerceptualImageFingerprint {
    /// 将完整 RGBA 图缩成 17×16，再比较相邻灰度像素形成 256 位差异哈希。
    fn from_rgba(image: &RgbaImage) -> Self {
        let reduced = image::imageops::resize(
            image,
            PERCEPTUAL_HASH_COLUMNS + 1,
            PERCEPTUAL_HASH_ROWS,
            FilterType::Triangle,
        );
        let mut difference_hash = [0_u64; 4];
        let mut reduced_luma = [0_u8; PERCEPTUAL_SAMPLE_COUNT];
        for (index, pixel) in reduced.pixels().enumerate() {
            reduced_luma[index] = composited_luma(pixel);
        }
        for row in 0..PERCEPTUAL_HASH_ROWS {
            for column in 0..PERCEPTUAL_HASH_COLUMNS {
                let sample_index = (row * (PERCEPTUAL_HASH_COLUMNS + 1) + column) as usize;
                let left = reduced_luma[sample_index];
                let right = reduced_luma[sample_index + 1];
                let index = (row * PERCEPTUAL_HASH_COLUMNS + column) as usize;
                if left > right {
                    difference_hash[index / u64::BITS as usize] |=
                        1_u64 << (index % u64::BITS as usize);
                }
            }
        }

        Self {
            width: image.width(),
            height: image.height(),
            difference_hash,
            reduced_luma,
        }
    }

    fn is_similar_to(&self, other: &Self) -> bool {
        if self.width != other.width || self.height != other.height {
            return false;
        }
        let luma_distance = self
            .reduced_luma
            .iter()
            .zip(other.reduced_luma)
            .map(|(left, right)| u32::from(left.abs_diff(right)))
            .sum::<u32>();
        if luma_distance > PERCEPTUAL_LUMA_MAE_LIMIT * PERCEPTUAL_SAMPLE_COUNT as u32 {
            return false;
        }
        self.difference_hash
            .iter()
            .zip(other.difference_hash)
            .map(|(left, right)| (left ^ right).count_ones())
            .sum::<u32>()
            <= PERCEPTUAL_HASH_DISTANCE_LIMIT
    }
}

#[cfg(not(target_os = "android"))]
fn composited_luma(pixel: &Rgba<u8>) -> u8 {
    let [red, green, blue, alpha] = pixel.0;
    let alpha = u32::from(alpha);
    let inverse_alpha = u32::from(u8::MAX) - alpha;
    let composite =
        |channel: u8| (u32::from(channel) * alpha + u32::from(u8::MAX) * inverse_alpha + 127) / 255;
    let red = composite(red);
    let green = composite(green);
    let blue = composite(blue);

    ((299 * red + 587 * green + 114 * blue + 500) / 1_000) as u8
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntryFingerprint {
    pub name: String,
    pub is_directory: bool,
    pub content_hash: String,
}

impl FileEntryFingerprint {
    fn digest(&self) -> blake3::Hash {
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"ecopaste-clipboard-file-entry-v1\0");
        hasher.update(&[u8::from(self.is_directory)]);
        update_length_prefixed(&mut hasher, self.name.as_bytes());
        update_length_prefixed(&mut hasher, self.content_hash.as_bytes());
        hasher.finalize()
    }
}

#[derive(Default)]
pub struct ClipboardFingerprintState {
    inner: Mutex<FingerprintState>,
}

#[derive(Default)]
struct FingerprintState {
    generation: u64,
    current: Option<ClipboardFingerprint>,
    pending_writebacks: VecDeque<PendingWriteback>,
    #[cfg(not(target_os = "android"))]
    recent_synced_images: VecDeque<RecentSyncedImage>,
}

struct PendingWriteback {
    generation: u64,
    token: String,
    published: Option<ClipboardFingerprint>,
    recorded_at: Instant,
}

#[cfg(not(target_os = "android"))]
struct RecentSyncedImage {
    fingerprint: ClipboardFingerprint,
    recorded_at: Instant,
    write_generation: Option<u64>,
}

#[derive(Clone)]
pub struct ClipboardObservation {
    generation: u64,
    #[cfg(not(target_os = "android"))]
    outbound_image: Option<ClipboardFingerprint>,
}

pub struct ClipboardWrite {
    generation: u64,
    previous: Option<ClipboardFingerprint>,
}

impl ClipboardFingerprintState {
    pub fn new() -> Self {
        Self::default()
    }

    /// 系统报告一次剪贴板变化时先失效当前语义指纹；若后续确认命中自身写回则按登记值恢复。
    pub fn begin_observation(&self) -> ClipboardObservation {
        let mut state = self
            .inner
            .lock()
            .expect("clipboard fingerprint state poisoned");
        state.generation = state.generation.wrapping_add(1);
        state.current = None;
        ClipboardObservation {
            generation: state.generation,
            #[cfg(not(target_os = "android"))]
            outbound_image: None,
        }
    }

    /// 仅在观察期间没有更新的剪贴板事件时提交结果，防止慢速文件任务覆盖新内容。
    pub fn commit_observation(
        &self,
        observation: &ClipboardObservation,
        fingerprint: ClipboardFingerprint,
    ) -> bool {
        let mut state = self
            .inner
            .lock()
            .expect("clipboard fingerprint state poisoned");
        if state.generation != observation.generation {
            return false;
        }
        state.current = Some(fingerprint);
        true
    }

    /// 判断本次系统监听事件是否对应未过期的自身写回：命中则消费单次令牌，并在当前代次恢复语义指纹。
    pub fn consume_pending_writeback(
        &self,
        observation: &ClipboardObservation,
        token: &str,
        observed_fingerprint: Option<&ClipboardFingerprint>,
    ) -> bool {
        self.consume_pending_writeback_at(observation, token, observed_fingerprint, Instant::now())
    }

    fn consume_pending_writeback_at(
        &self,
        observation: &ClipboardObservation,
        token: &str,
        observed_fingerprint: Option<&ClipboardFingerprint>,
        now: Instant,
    ) -> bool {
        let mut state = self
            .inner
            .lock()
            .expect("clipboard fingerprint state poisoned");
        prune_pending_writebacks(&mut state, now);
        let Some(index) = state
            .pending_writebacks
            .iter()
            .position(|entry| entry.token == token)
        else {
            return false;
        };
        let entry = state
            .pending_writebacks
            .remove(index)
            .expect("checked pending writeback index");
        if state.generation == observation.generation && state.current.is_none() {
            state.current = entry.published.or_else(|| observed_fingerprint.cloned());
        }
        true
    }

    /// Captures clipboard changes while an asynchronous sync download is running.
    pub fn generation(&self) -> u64 {
        self.inner
            .lock()
            .expect("clipboard fingerprint state poisoned")
            .generation
    }

    pub fn matches(&self, fingerprint: &ClipboardFingerprint) -> bool {
        let state = self
            .inner
            .lock()
            .expect("clipboard fingerprint state poisoned");
        state.current.as_ref() == Some(fingerprint)
    }

    /// 只与最近真正进入同步队列或由同步自动写入的图片比较，避免影响普通历史去重。
    #[cfg(not(target_os = "android"))]
    pub fn matches_recent_synced_image(&self, fingerprint: &ClipboardFingerprint) -> bool {
        if fingerprint.perceptual_image.is_none() {
            return false;
        }
        self.matches_recent_synced_image_at(fingerprint, Instant::now())
    }

    /// 同步事件成功落入本地事件队列后，短期记录其感知指纹以识别远程桌面反射。
    #[cfg(not(target_os = "android"))]
    pub fn remember_synced_image(&self, fingerprint: &ClipboardFingerprint) {
        if fingerprint.perceptual_image.is_none() {
            return;
        }
        let mut state = self
            .inner
            .lock()
            .expect("clipboard fingerprint state poisoned");
        remember_synced_image_at(&mut state, fingerprint.clone(), Instant::now(), None);
    }

    /// 写系统剪贴板前登记本地抑制令牌并按需发布目标语义指纹；写入失败时可按代次安全回滚。
    pub fn begin_write_with_token(
        &self,
        token: String,
        published: Option<ClipboardFingerprint>,
        synced: bool,
    ) -> ClipboardWrite {
        self.begin_write_at(token, published, synced, Instant::now())
    }

    fn begin_write_at(
        &self,
        token: String,
        published: Option<ClipboardFingerprint>,
        synced: bool,
        now: Instant,
    ) -> ClipboardWrite {
        let _ = synced;
        let mut state = self
            .inner
            .lock()
            .expect("clipboard fingerprint state poisoned");
        prune_pending_writebacks(&mut state, now);
        state.generation = state.generation.wrapping_add(1);
        let generation = state.generation;
        #[cfg(not(target_os = "android"))]
        let recent_image = if synced {
            published.as_ref().and_then(|fingerprint| {
                fingerprint
                    .perceptual_image
                    .as_ref()
                    .map(|_| fingerprint.clone())
            })
        } else {
            None
        };
        let previous = std::mem::replace(&mut state.current, published.clone());
        state.pending_writebacks.push_back(PendingWriteback {
            generation,
            token,
            published,
            recorded_at: now,
        });
        #[cfg(not(target_os = "android"))]
        if let Some(recent_image) = recent_image {
            remember_synced_image_at(&mut state, recent_image, now, Some(generation));
        }
        ClipboardWrite {
            generation,
            previous,
        }
    }

    pub fn rollback_write(&self, write: ClipboardWrite) {
        let mut state = self
            .inner
            .lock()
            .expect("clipboard fingerprint state poisoned");
        state
            .pending_writebacks
            .retain(|entry| entry.generation != write.generation);
        #[cfg(not(target_os = "android"))]
        state
            .recent_synced_images
            .retain(|recent| recent.write_generation != Some(write.generation));
        if state.generation == write.generation {
            state.current = write.previous;
        }
    }

    #[cfg(not(target_os = "android"))]
    fn matches_recent_synced_image_at(
        &self,
        fingerprint: &ClipboardFingerprint,
        now: Instant,
    ) -> bool {
        let Some(perceptual) = fingerprint.perceptual_image.as_ref() else {
            return false;
        };
        let mut state = self
            .inner
            .lock()
            .expect("clipboard fingerprint state poisoned");
        prune_recent_synced_images(&mut state, now);
        state.recent_synced_images.iter().any(|recent| {
            recent.fingerprint.exact != fingerprint.exact
                && recent
                    .fingerprint
                    .perceptual_image
                    .as_ref()
                    .is_some_and(|candidate| candidate.is_similar_to(perceptual))
        })
    }
}

#[cfg(not(target_os = "android"))]
impl ClipboardObservation {
    /// 把监听阶段已完成的图片指纹带到异步同步入队阶段，不重新读取或解码图片。
    pub fn with_outbound_image(mut self, fingerprint: ClipboardFingerprint) -> Self {
        self.outbound_image = Some(fingerprint);
        self
    }

    pub fn outbound_image(&self) -> Option<&ClipboardFingerprint> {
        self.outbound_image.as_ref()
    }
}

fn prune_pending_writebacks(state: &mut FingerprintState, now: Instant) {
    state.pending_writebacks.retain(|entry| {
        now.checked_duration_since(entry.recorded_at)
            .is_some_and(|age| age <= WRITEBACK_SUPPRESS_TTL)
    });
}

#[cfg(not(target_os = "android"))]
fn local_files_suppression_token_with_case(content: &str, case_insensitive: bool) -> String {
    let mut normalized = content
        .split('\n')
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| normalize_local_file_path(value, case_insensitive))
        .collect::<Vec<_>>();
    normalized.sort_unstable();
    hash_parts(LOCAL_FILES_DOMAIN, normalized.iter().map(String::as_bytes))
}

#[cfg(not(target_os = "android"))]
fn normalize_local_file_path(path: &str, case_insensitive: bool) -> String {
    let stripped = path.strip_prefix("file://").unwrap_or(path);
    let unified = if case_insensitive {
        stripped.replace('\\', "/")
    } else {
        stripped.to_owned()
    };
    let trimmed = trim_trailing_path_separators(&unified);
    if case_insensitive {
        trimmed.to_lowercase()
    } else {
        trimmed.to_owned()
    }
}

#[cfg(not(target_os = "android"))]
fn trim_trailing_path_separators(path: &str) -> &str {
    if path == "/" {
        return path;
    }
    if path.len() == 3 && path.as_bytes()[1] == b':' && path.as_bytes()[2] == b'/' {
        return path;
    }
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return "/";
    }
    if trimmed.len() == 2 && trimmed.as_bytes()[1] == b':' {
        return &path[..3];
    }
    trimmed
}

#[cfg(not(target_os = "android"))]
fn remember_synced_image_at(
    state: &mut FingerprintState,
    fingerprint: ClipboardFingerprint,
    now: Instant,
    write_generation: Option<u64>,
) {
    prune_recent_synced_images(state, now);
    if state.recent_synced_images.len() == RECENT_SYNCED_IMAGE_LIMIT {
        state.recent_synced_images.pop_front();
    }
    state.recent_synced_images.push_back(RecentSyncedImage {
        fingerprint,
        recorded_at: now,
        write_generation,
    });
}

#[cfg(not(target_os = "android"))]
fn prune_recent_synced_images(state: &mut FingerprintState, now: Instant) {
    state.recent_synced_images.retain(|recent| {
        now.checked_duration_since(recent.recorded_at)
            .is_some_and(|age| age <= RECENT_SYNCED_IMAGE_TTL)
    });
}

fn hash_parts<'a>(domain: &[u8], parts: impl IntoIterator<Item = &'a [u8]>) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(domain);
    for part in parts {
        update_length_prefixed(&mut hasher, part);
    }
    hasher.finalize().to_hex().to_string()
}

fn update_length_prefixed(hasher: &mut blake3::Hasher, value: &[u8]) {
    hasher.update(&(value.len() as u64).to_le_bytes());
    hasher.update(value);
}
