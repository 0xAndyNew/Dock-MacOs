use crate::config::PinnedApp;
use crate::platform::window_tracker::TrackedWindow;
use crate::platform::{from_wide_slice, to_wide};
use std::collections::{HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Instant;
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Storage::FileSystem::GetDriveTypeW;
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER,
    HKEY_LOCAL_MACHINE, KEY_READ, REG_SZ,
};

const DRIVE_FIXED: u32 = 3;
const MAX_INDEXED_FILES: usize = 120_000;
const MAX_BFS_DEPTH: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SystemActionKind {
    DockSettings,
    WinSettings(&'static str),
    LockScreen,
    Sleep,
    Restart,
    ShutDown,
    EmptyTrash,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchEntryKind {
    OpenWindow(isize),
    Application,
    SystemAction(SystemActionKind),
    Folder,
    File,
    Calculator(String),
    WebSearch(String),
}

impl SearchEntryKind {
    pub fn badge_label(&self) -> &'static str {
        match self {
            SearchEntryKind::OpenWindow(_) => "Đang mở",
            SearchEntryKind::Application => "Ứng dụng",
            SearchEntryKind::SystemAction(_) => "Hệ thống",
            SearchEntryKind::Folder => "Thư mục",
            SearchEntryKind::File => "Tệp tin",
            SearchEntryKind::Calculator(_) => "Máy tính",
            SearchEntryKind::WebSearch(_) => "Web",
        }
    }
}

#[derive(Debug, Clone)]
pub struct SearchResult {
    pub title: String,
    pub subtitle: String,
    pub path: String,
    pub kind: SearchEntryKind,
    pub score: i32,
}

#[derive(Debug, Clone)]
struct IndexedItem {
    title: String,
    title_folded: String,
    subtitle: String,
    path: String,
    path_folded: String,
    kind: SearchEntryKind,
}

#[derive(Default)]
struct IndexSnapshot {
    apps_and_actions: Vec<IndexedItem>,
    files_and_folders: Vec<IndexedItem>,
}

/// Thread-safe background whole-Windows indexer & ultra-fast Vietnamese-aware fuzzy search engine.
pub struct SearchIndex {
    snapshot: Arc<RwLock<IndexSnapshot>>,
    indexing: Arc<AtomicBool>,
    indexed_count: Arc<AtomicUsize>,
    last_started: Mutex<Option<Instant>>,
}

impl SearchIndex {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            snapshot: Arc::new(RwLock::new(IndexSnapshot::default())),
            indexing: Arc::new(AtomicBool::new(false)),
            indexed_count: Arc::new(AtomicUsize::new(0)),
            last_started: Mutex::new(None),
        })
    }

    pub fn is_indexing(&self) -> bool {
        self.indexing.load(Ordering::Relaxed)
    }

    pub fn indexed_count(&self) -> usize {
        self.indexed_count.load(Ordering::Relaxed)
    }

    /// Triggers an asynchronous background scan if not already running and either `force` is true
    /// or the previous scan is older than 5 minutes.
    pub fn ensure_indexed(
        self: &Arc<Self>,
        pinned_apps: Vec<PinnedApp>,
        extra_folders: Vec<String>,
        search_files: bool,
        force: bool,
    ) {
        if !force {
            if let Ok(guard) = self.last_started.lock() {
                if let Some(t) = *guard {
                    if t.elapsed().as_secs() < 300 {
                        return;
                    }
                }
            }
        }
        if self
            .indexing
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        if let Ok(mut guard) = self.last_started.lock() {
            *guard = Some(Instant::now());
        }

        let snapshot = self.snapshot.clone();
        let indexing = self.indexing.clone();
        let indexed_count = self.indexed_count.clone();

        std::thread::spawn(move || {
            // Phase 1: Instant apps, shortcuts, App Paths & system actions (< 150ms)
            let apps = collect_apps_and_actions(&pinned_apps);
            let app_len = apps.len();
            if let Ok(mut w) = snapshot.write() {
                w.apps_and_actions = apps;
                if !search_files {
                    w.files_and_folders.clear();
                }
            }
            indexed_count.store(app_len, Ordering::Relaxed);

            // Phase 2: Full-Windows multi-drive BFS file & folder scan
            if search_files {
                let mut files: Vec<IndexedItem> = Vec::with_capacity(16_384);
                let mut seen_dirs: HashSet<String> = HashSet::with_capacity(4_096);
                let mut queue: VecDeque<(PathBuf, usize)> = VecDeque::new();

                // Priority 1: User personal folders + user-configured extra folders
                for root in priority_user_roots(&extra_folders) {
                    if root.is_dir() {
                        let key = root.to_string_lossy().to_ascii_lowercase();
                        if seen_dirs.insert(key) {
                            queue.push_back((root, 0));
                        }
                    }
                }

                // Priority 2: Every fixed local Windows drive (D:\, E:\, ... then C:\)
                let mut drives = enumerate_fixed_drives();
                // Put non-C drives first (usually work/data drives), then C:\
                drives.sort_by_key(|p| {
                    let s = p.to_string_lossy().to_ascii_uppercase();
                    if s.starts_with("C:") { 1 } else { 0 }
                });
                for drv in drives {
                    let key = drv.to_string_lossy().to_ascii_lowercase();
                    if seen_dirs.insert(key) {
                        queue.push_back((drv, 0));
                    }
                }

                let mut dirs_visited = 0usize;
                let mut last_published = 0usize;

                while let Some((dir, depth)) = queue.pop_front() {
                    if files.len() >= MAX_INDEXED_FILES {
                        break;
                    }
                    let Ok(rd) = fs::read_dir(&dir) else {
                        continue;
                    };
                    dirs_visited += 1;

                    for entry in rd.flatten() {
                        if files.len() >= MAX_INDEXED_FILES {
                            break;
                        }
                        let path = entry.path();
                        let Some(name_os) = path.file_name() else {
                            continue;
                        };
                        let name = name_os.to_string_lossy().into_owned();
                        if name.is_empty() || name.starts_with('.') || name.starts_with('$') {
                            continue;
                        }

                        let Ok(ft) = entry.file_type() else {
                            continue;
                        };
                        if ft.is_symlink() {
                            continue;
                        }

                        let is_dir = ft.is_dir();
                        let name_lower = name.to_ascii_lowercase();
                        if is_dir && is_skipped_directory(&name_lower) {
                            continue;
                        }
                        if !is_dir && is_skipped_file_ext(&name_lower) {
                            continue;
                        }

                        let full_str = path.to_string_lossy().into_owned();
                        let title_folded = fold_vietnamese(&name);
                        let path_folded = fold_vietnamese(&full_str);
                        let parent_sub = dir.to_string_lossy().into_owned();

                        files.push(IndexedItem {
                            title: name,
                            title_folded,
                            subtitle: parent_sub,
                            path: full_str.clone(),
                            path_folded,
                            kind: if is_dir {
                                SearchEntryKind::Folder
                            } else {
                                SearchEntryKind::File
                            },
                        });

                        if is_dir && depth < MAX_BFS_DEPTH {
                            let dkey = full_str.to_ascii_lowercase();
                            if seen_dirs.insert(dkey) {
                                queue.push_back((path, depth + 1));
                            }
                        }
                    }

                    // Publish incremental progress so user can search immediately while scan continues
                    if files.len().saturating_sub(last_published) >= 4_000 {
                        last_published = files.len();
                        if let Ok(mut w) = snapshot.write() {
                            w.files_and_folders = files.clone();
                        }
                        indexed_count.store(app_len + files.len(), Ordering::Relaxed);
                    }
                    // Gentle yield so background indexing stays completely imperceptible
                    if dirs_visited % 800 == 0 {
                        std::thread::sleep(std::time::Duration::from_millis(1));
                    }
                }

                let total = app_len + files.len();
                if let Ok(mut w) = snapshot.write() {
                    w.files_and_folders = files;
                }
                indexed_count.store(total, Ordering::Relaxed);
            }

            indexing.store(false, Ordering::SeqCst);
        });
    }

    /// Queries open windows, apps, system commands, full-Windows files, direct paths, calculator, and web fallback.
    pub fn search(
        &self,
        raw_query: &str,
        open_windows: &[TrackedWindow],
        include_files: bool,
        max_results: usize,
    ) -> Vec<SearchResult> {
        let query = raw_query.trim();
        let mut results: Vec<SearchResult> = Vec::with_capacity(max_results + 4);

        // Empty query -> quick launcher suggestions (open windows + top apps)
        if query.is_empty() {
            for w in open_windows.iter().take(3) {
                results.push(SearchResult {
                    title: if w.title.is_empty() {
                        w.app_name.clone()
                    } else {
                        w.title.clone()
                    },
                    subtitle: format!("{} · Cửa sổ đang mở", w.app_name),
                    path: w.exe_path.clone(),
                    kind: SearchEntryKind::OpenWindow(w.hwnd),
                    score: 1000,
                });
            }
            if let Ok(snap) = self.snapshot.read() {
                for app in snap.apps_and_actions.iter().take(max_results) {
                    if results.len() >= max_results {
                        break;
                    }
                    if matches!(app.kind, SearchEntryKind::Application) {
                        results.push(SearchResult {
                            title: app.title.clone(),
                            subtitle: app.subtitle.clone(),
                            path: app.path.clone(),
                            kind: app.kind.clone(),
                            score: 500,
                        });
                    }
                }
            }
            return results;
        }

        // 1. Direct filesystem path browsing (e.g. `D:\`, `C:\Users\`, `D:\Dock`)
        if is_direct_windows_path(query) {
            let direct = query_direct_path(query, max_results);
            if !direct.is_empty() {
                return direct;
            }
        }

        // 2. Quick Calculator evaluation (e.g. `250000 * 12`, `(15 + 7) / 2`)
        if let Some(calc_val) = eval_math_expression(query) {
            results.push(SearchResult {
                title: format!("= {}", calc_val),
                subtitle: format!("{}  ·  Nhấn Enter để sao chép kết quả", query),
                path: String::new(),
                kind: SearchEntryKind::Calculator(calc_val),
                score: 5000,
            });
        }

        let q_folded = fold_vietnamese(query);
        let mut seen_keys: HashSet<String> = HashSet::new();

        // 3. Currently open windows (instant switch!)
        for w in open_windows {
            let title_disp = if w.title.is_empty() {
                w.app_name.clone()
            } else {
                w.title.clone()
            };
            let tf = fold_vietnamese(&format!("{} {}", w.app_name, title_disp));
            let pf = fold_vietnamese(&w.exe_path);
            if let Some(s) = fuzzy_score(&q_folded, &tf, &pf) {
                results.push(SearchResult {
                    title: title_disp,
                    subtitle: format!("{} · Chuyển sang cửa sổ", w.app_name),
                    path: w.exe_path.clone(),
                    kind: SearchEntryKind::OpenWindow(w.hwnd),
                    score: s + 260,
                });
            }
        }

        // 4. Indexed Apps, System Actions, and Whole-Windows Files & Folders
        if let Ok(snap) = self.snapshot.read() {
            for item in &snap.apps_and_actions {
                if let Some(s) = fuzzy_score(&q_folded, &item.title_folded, &item.path_folded) {
                    let dedup = format!("app:{}", item.title_folded);
                    if seen_keys.insert(dedup) {
                        let boost = match item.kind {
                            SearchEntryKind::Application => 220,
                            SearchEntryKind::SystemAction(_) => 180,
                            _ => 0,
                        };
                        results.push(SearchResult {
                            title: item.title.clone(),
                            subtitle: item.subtitle.clone(),
                            path: item.path.clone(),
                            kind: item.kind.clone(),
                            score: s + boost,
                        });
                    }
                }
            }

            if include_files {
                // Keep top file/folder candidates bounded for fast sorting
                let mut file_hits: Vec<(i32, &IndexedItem)> = Vec::new();
                for item in &snap.files_and_folders {
                    if let Some(s) = fuzzy_score(&q_folded, &item.title_folded, &item.path_folded) {
                        let boost = if matches!(item.kind, SearchEntryKind::Folder) {
                            35
                        } else {
                            0
                        };
                        let total = s + boost;
                        if file_hits.len() < 48 {
                            file_hits.push((total, item));
                        } else if let Some((min_idx, (min_score, _))) = file_hits
                            .iter()
                            .enumerate()
                            .min_by_key(|(_, (sc, _))| *sc)
                        {
                            if total > *min_score {
                                file_hits[min_idx] = (total, item);
                            }
                        }
                    }
                }
                for (sc, item) in file_hits {
                    let dedup = format!("fs:{}", item.path.to_ascii_lowercase());
                    if seen_keys.insert(dedup) {
                        results.push(SearchResult {
                            title: item.title.clone(),
                            subtitle: item.subtitle.clone(),
                            path: item.path.clone(),
                            kind: item.kind.clone(),
                            score: sc,
                        });
                    }
                }
            }
        }

        // 5. URL or Google web search fallback
        let lower_q = query.to_ascii_lowercase();
        if lower_q.starts_with("http://")
            || lower_q.starts_with("https://")
            || lower_q.starts_with("www.")
        {
            let url = if lower_q.starts_with("www.") {
                format!("https://{}", query)
            } else {
                query.to_string()
            };
            results.push(SearchResult {
                title: format!("Mở trang web: {}", query),
                subtitle: url.clone(),
                path: String::new(),
                kind: SearchEntryKind::WebSearch(url),
                score: 1800,
            });
        } else if results.len() < max_results {
            let encoded = percent_encode_query(query);
            let url = format!("https://www.google.com/search?q={}", encoded);
            results.push(SearchResult {
                title: format!("Tìm trên Google: \"{}\"", query),
                subtitle: "Mở trình duyệt mặc định để tìm kiếm".into(),
                path: String::new(),
                kind: SearchEntryKind::WebSearch(url),
                score: -100,
            });
        }

        results.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.title.cmp(&b.title)));
        results.truncate(max_results);
        results
    }
}

/// Folds Vietnamese diacritics and Unicode letters into lowercase ASCII so `"tai lieu"` matches `"Tài liệu"`.
pub fn fold_vietnamese(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        let mapped = match ch {
            'á' | 'à' | 'ả' | 'ã' | 'ạ' | 'ă' | 'ắ' | 'ằ' | 'ẳ' | 'ẵ' | 'ặ' | 'â' | 'ấ' | 'ầ'
            | 'ẩ' | 'ẫ' | 'ậ' | 'Á' | 'À' | 'Ả' | 'Ã' | 'Ạ' | 'Ă' | 'Ắ' | 'Ằ' | 'Ẳ' | 'Ẵ' | 'Ặ'
            | 'Â' | 'Ấ' | 'Ầ' | 'Ẩ' | 'Ẫ' | 'Ậ' => 'a',
            'é' | 'è' | 'ẻ' | 'ẽ' | 'ẹ' | 'ê' | 'ế' | 'ề' | 'ể' | 'ễ' | 'ệ' | 'É' | 'È' | 'Ẻ'
            | 'Ẽ' | 'Ẹ' | 'Ê' | 'Ế' | 'Ề' | 'Ể' | 'Ễ' | 'Ệ' => 'e',
            'í' | 'ì' | 'ỉ' | 'ĩ' | 'ị' | 'Í' | 'Ì' | 'Ỉ' | 'Ĩ' | 'Ị' => 'i',
            'ó' | 'ò' | 'ỏ' | 'õ' | 'ọ' | 'ô' | 'ố' | 'ồ' | 'ổ' | 'ỗ' | 'ộ' | 'ơ' | 'ớ' | 'ờ'
            | 'ở' | 'ỡ' | 'ợ' | 'Ó' | 'Ò' | 'Ỏ' | 'Õ' | 'Ọ' | 'Ô' | 'Ố' | 'Ồ' | 'Ổ' | 'Ỗ' | 'Ộ'
            | 'Ơ' | 'Ớ' | 'Ờ' | 'Ở' | 'Ỡ' | 'Ợ' => 'o',
            'ú' | 'ù' | 'ủ' | 'ũ' | 'ụ' | 'ư' | 'ứ' | 'ừ' | 'ử' | 'ữ' | 'ự' | 'Ú' | 'Ù' | 'Ủ'
            | 'Ũ' | 'Ụ' | 'Ư' | 'Ứ' | 'Ừ' | 'Ử' | 'Ữ' | 'Ự' => 'u',
            'ý' | 'ỳ' | 'ỷ' | 'ỹ' | 'ỵ' | 'Ý' | 'Ỳ' | 'Ỷ' | 'Ỹ' | 'Ỵ' => 'y',
            'đ' | 'Đ' => 'd',
            c => {
                for lc in c.to_lowercase() {
                    out.push(lc);
                }
                continue;
            }
        };
        out.push(mapped);
    }
    out
}

/// Scores how well `query_folded` matches `name_folded` (or `path_folded`). Higher is better.
pub fn fuzzy_score(query_folded: &str, name_folded: &str, path_folded: &str) -> Option<i32> {
    if query_folded.is_empty() {
        return Some(0);
    }
    let tokens: Vec<&str> = query_folded.split_whitespace().collect();
    if tokens.is_empty() {
        return Some(0);
    }

    // Fast path for single token
    if tokens.len() == 1 {
        return score_single_token(tokens[0], name_folded, path_folded);
    }

    // Multi-word query: every token must match either name or path
    let mut sum = 0i32;
    for tok in tokens {
        let s = score_single_token(tok, name_folded, path_folded)?;
        sum += s;
    }
    Some(sum / 2 + 120)
}

fn score_single_token(tok: &str, name: &str, path: &str) -> Option<i32> {
    if name == tok {
        return Some(1200);
    }
    if name.starts_with(tok) {
        let penalty = (name.len().saturating_sub(tok.len())).min(120) as i32;
        return Some(960 - penalty);
    }
    if let Some(pos) = name.find(tok) {
        let word_boundary = pos == 0
            || name
                .as_bytes()
                .get(pos - 1)
                .map_or(false, |&b| matches!(b, b' ' | b'-' | b'_' | b'.' | b'\\' | b'/'));
        let base = if word_boundary { 820 } else { 640 };
        let penalty = (pos.min(100) as i32) * 2;
        return Some(base - penalty);
    }

    // Acronym match (e.g. "vsc" -> "visual studio code", "tm" -> "task manager")
    if tok.len() >= 2 && tok.len() <= 8 {
        let acronym: String = name
            .split(|c: char| !c.is_alphanumeric())
            .filter_map(|w| w.chars().next())
            .collect();
        if acronym.starts_with(tok) {
            return Some(760 - (acronym.len().saturating_sub(tok.len()) as i32 * 10));
        }
    }

    // Ordered fuzzy subsequence on name (for short queries >= 2 chars)
    if tok.len() >= 2 && tok.len() <= 24 {
        let mut t_chars = tok.chars();
        let mut cur = t_chars.next()?;
        let mut gaps = 0i32;
        let mut started = false;
        let mut matched_all = false;
        for ch in name.chars() {
            if ch == cur {
                started = true;
                if let Some(next) = t_chars.next() {
                    cur = next;
                } else {
                    matched_all = true;
                    break;
                }
            } else if started {
                gaps += 1;
            }
        }
        if matched_all && gaps <= 24 {
            return Some(420 - gaps * 8);
        }
    }

    // Path substring match (e.g. searching folder path + filename)
    if !path.is_empty() && path.contains(tok) {
        return Some(180);
    }

    None
}

/// Evaluates simple math expressions (`+ - * / % ^ ( )`) safely without panicking.
pub fn eval_math_expression(raw: &str) -> Option<String> {
    let s = raw.trim().trim_start_matches('=').trim_end_matches('=').trim();
    if s.len() < 3 {
        return None;
    }
    let has_op = s
        .chars()
        .any(|c| matches!(c, '+' | '-' | '*' | '/' | '^' | '%' | '(' | ')'));
    let has_digit = s.chars().any(|c| c.is_ascii_digit());
    if !has_op || !has_digit {
        return None;
    }
    if !s
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | '*' | '/' | '^' | '%' | '(' | ')' | '.' | ' '))
    {
        return None;
    }

    let bytes = s.as_bytes();
    let mut pos = 0usize;
    let val = parse_add_sub(bytes, &mut pos)?;
    skip_ws(bytes, &mut pos);
    if pos != bytes.len() || !val.is_finite() {
        return None;
    }

    if (val - val.round()).abs() < 1e-9 && val.abs() < 1e15 {
        Some(format!("{}", val.round() as i64))
    } else {
        let formatted = format!("{:.6}", val);
        let trimmed = formatted.trim_end_matches('0').trim_end_matches('.');
        Some(trimmed.to_string())
    }
}

fn skip_ws(b: &[u8], pos: &mut usize) {
    while *pos < b.len() && b[*pos] == b' ' {
        *pos += 1;
    }
}

fn parse_add_sub(b: &[u8], pos: &mut usize) -> Option<f64> {
    let mut left = parse_mul_div(b, pos)?;
    loop {
        skip_ws(b, pos);
        if *pos >= b.len() {
            break;
        }
        match b[*pos] {
            b'+' => {
                *pos += 1;
                left += parse_mul_div(b, pos)?;
            }
            b'-' => {
                *pos += 1;
                left -= parse_mul_div(b, pos)?;
            }
            _ => break,
        }
    }
    Some(left)
}

fn parse_mul_div(b: &[u8], pos: &mut usize) -> Option<f64> {
    let mut left = parse_pow(b, pos)?;
    loop {
        skip_ws(b, pos);
        if *pos >= b.len() {
            break;
        }
        match b[*pos] {
            b'*' => {
                *pos += 1;
                left *= parse_pow(b, pos)?;
            }
            b'/' => {
                *pos += 1;
                let r = parse_pow(b, pos)?;
                if r.abs() < 1e-15 {
                    return None;
                }
                left /= r;
            }
            b'%' => {
                *pos += 1;
                let r = parse_pow(b, pos)?;
                if r.abs() < 1e-15 {
                    return None;
                }
                left %= r;
            }
            _ => break,
        }
    }
    Some(left)
}

fn parse_pow(b: &[u8], pos: &mut usize) -> Option<f64> {
    let base = parse_unary(b, pos)?;
    skip_ws(b, pos);
    if *pos < b.len() && b[*pos] == b'^' {
        *pos += 1;
        let exp = parse_pow(b, pos)?;
        Some(base.powf(exp))
    } else {
        Some(base)
    }
}

fn parse_unary(b: &[u8], pos: &mut usize) -> Option<f64> {
    skip_ws(b, pos);
    if *pos >= b.len() {
        return None;
    }
    match b[*pos] {
        b'+' => {
            *pos += 1;
            parse_unary(b, pos)
        }
        b'-' => {
            *pos += 1;
            Some(-parse_unary(b, pos)?)
        }
        b'(' => {
            *pos += 1;
            let v = parse_add_sub(b, pos)?;
            skip_ws(b, pos);
            if *pos < b.len() && b[*pos] == b')' {
                *pos += 1;
                Some(v)
            } else {
                None
            }
        }
        _ => parse_number(b, pos),
    }
}

fn parse_number(b: &[u8], pos: &mut usize) -> Option<f64> {
    skip_ws(b, pos);
    let start = *pos;
    let mut saw_dot = false;
    while *pos < b.len() {
        let c = b[*pos];
        if c.is_ascii_digit() {
            *pos += 1;
        } else if c == b'.' && !saw_dot {
            saw_dot = true;
            *pos += 1;
        } else {
            break;
        }
    }
    if *pos == start {
        return None;
    }
    std::str::from_utf8(&b[start..*pos]).ok()?.parse::<f64>().ok()
}

fn enumerate_fixed_drives() -> Vec<PathBuf> {
    let mut drives = Vec::new();
    for letter in b'A'..=b'Z' {
        let root = format!("{}:\\", letter as char);
        let wide = to_wide(&root);
        let dtype = unsafe { GetDriveTypeW(PCWSTR(wide.as_ptr())) };
        if dtype == DRIVE_FIXED {
            let pb = PathBuf::from(&root);
            if pb.exists() {
                drives.push(pb);
            }
        }
    }
    drives
}

fn priority_user_roots(extra_folders: &[String]) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(p) = dirs::desktop_dir() {
        roots.push(p);
    }
    if let Some(p) = dirs::document_dir() {
        roots.push(p);
    }
    if let Some(p) = dirs::download_dir() {
        roots.push(p);
    }
    if let Some(p) = dirs::picture_dir() {
        roots.push(p);
    }
    if let Some(p) = dirs::video_dir() {
        roots.push(p);
    }
    if let Some(p) = dirs::audio_dir() {
        roots.push(p);
    }
    for extra in extra_folders {
        let trimmed = extra.trim();
        if !trimmed.is_empty() {
            roots.push(PathBuf::from(trimmed));
        }
    }
    roots
}

fn is_skipped_directory(name_lower: &str) -> bool {
    matches!(
        name_lower,
        "windows"
            | "programdata"
            | "system volume information"
            | "recovery"
            | "msocache"
            | "perflogs"
            | "winsxs"
            | "installer"
            | "package cache"
            | "windowsapps"
            | "appdata"
            | "node_modules"
            | "target"
            | "__pycache__"
            | "venv"
            | "site-packages"
            | "bower_components"
            | "cache"
            | "temp"
            | "tmp"
            | "logs"
    )
}

fn is_skipped_file_ext(name_lower: &str) -> bool {
    name_lower.ends_with(".tmp")
        || name_lower.ends_with(".log")
        || name_lower.ends_with(".sys")
        || name_lower.ends_with(".dll")
        || name_lower.ends_with(".mui")
        || name_lower.ends_with(".cat")
        || name_lower.ends_with(".etl")
        || name_lower.ends_with(".dat")
        || name_lower.ends_with(".ini")
        || name_lower.ends_with(".db")
        || name_lower.ends_with(".lock")
}

fn collect_apps_and_actions(pinned_apps: &[PinnedApp]) -> Vec<IndexedItem> {
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    // 1. Built-in quick Windows & MacDock system commands
    let sys_cmds: &[(&str, &str, SystemActionKind)] = &[
        ("Dock Settings · Cài đặt MacDock", "Mở cài đặt MacDock", SystemActionKind::DockSettings),
        ("Windows Settings · Cài đặt Windows", "ms-settings:", SystemActionKind::WinSettings("ms-settings:")),
        ("Bluetooth & Devices", "Cài đặt kết nối Bluetooth", SystemActionKind::WinSettings("ms-settings:bluetooth")),
        ("Wi-Fi & Network", "Cài đặt mạng Wi-Fi", SystemActionKind::WinSettings("ms-settings:network-wifi")),
        ("Display · Màn hình", "Độ phân giải & đa màn hình", SystemActionKind::WinSettings("ms-settings:display")),
        ("Sound · Âm thanh", "Thiết bị đầu ra & âm lượng", SystemActionKind::WinSettings("ms-settings:sound")),
        ("Night Light · Ánh sáng ban đêm", "Lọc ánh sáng xanh", SystemActionKind::WinSettings("ms-settings:nightlight")),
        ("Focus · Tập trung (Do Not Disturb)", "Chế độ không làm phiền", SystemActionKind::WinSettings("ms-settings:quiethours")),
        ("Mobile Hotspot · Điểm phát sóng", "Chia sẻ mạng Wi-Fi", SystemActionKind::WinSettings("ms-settings:network-mobilehotspot")),
        ("Airplane Mode · Chế độ máy bay", "Ngắt toàn bộ kết nối không dây", SystemActionKind::WinSettings("ms-settings:network-airplanemode")),
        ("Lock Screen · Khóa màn hình", "Khóa máy tính ngay lập tức", SystemActionKind::LockScreen),
        ("Sleep · Chế độ ngủ", "Đưa máy tính vào trạng thái ngủ", SystemActionKind::Sleep),
        ("Restart · Khởi động lại", "Khởi động lại Windows", SystemActionKind::Restart),
        ("Shut Down · Tắt máy", "Tắt nguồn máy tính", SystemActionKind::ShutDown),
        ("Empty Trash · Dọn thùng rác", "Xóa sạch Recycle Bin", SystemActionKind::EmptyTrash),
    ];
    for (title, sub, act) in sys_cmds {
        out.push(IndexedItem {
            title: (*title).into(),
            title_folded: fold_vietnamese(title),
            subtitle: (*sub).into(),
            path: String::new(),
            path_folded: fold_vietnamese(sub),
            kind: SearchEntryKind::SystemAction(act.clone()),
        });
    }

    // 2. Pinned Dock apps
    for p in pinned_apps {
        let key = fold_vietnamese(&p.name);
        if seen.insert(key.clone()) {
            out.push(IndexedItem {
                title: p.name.clone(),
                title_folded: key,
                subtitle: p.path.clone(),
                path: p.path.clone(),
                path_folded: fold_vietnamese(&p.path),
                kind: SearchEntryKind::Application,
            });
        }
    }

    // 3. Start Menu Programs (Common + Current User) & Desktop `.lnk` shortcuts
    let mut shortcut_roots = Vec::new();
    if let Ok(pd) = std::env::var("ProgramData") {
        shortcut_roots.push(PathBuf::from(pd).join(r"Microsoft\Windows\Start Menu\Programs"));
    }
    if let Ok(ad) = std::env::var("APPDATA") {
        shortcut_roots.push(PathBuf::from(ad).join(r"Microsoft\Windows\Start Menu\Programs"));
    }
    if let Some(desk) = dirs::desktop_dir() {
        shortcut_roots.push(desk);
    }

    let mut q: VecDeque<(PathBuf, usize)> = shortcut_roots.into_iter().map(|p| (p, 0)).collect();
    while let Some((dir, depth)) = q.pop_front() {
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        for ent in rd.flatten() {
            let p = ent.path();
            let Ok(ft) = ent.file_type() else { continue };
            if ft.is_dir() && depth < 4 {
                q.push_back((p, depth + 1));
                continue;
            }
            if !ft.is_file() {
                continue;
            }
            let ext = p
                .extension()
                .and_then(|s| s.to_str())
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default();
            if ext != "lnk" && ext != "appref-ms" && ext != "exe" {
                continue;
            }
            let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let stem_lower = stem.to_ascii_lowercase();
            if stem_lower.contains("uninstall")
                || stem_lower.contains("readme")
                || stem_lower.contains("help")
                || stem_lower.contains("website")
            {
                continue;
            }
            let folded = fold_vietnamese(stem);
            if seen.insert(folded.clone()) {
                let full = p.to_string_lossy().into_owned();
                out.push(IndexedItem {
                    title: stem.to_string(),
                    title_folded: folded,
                    subtitle: full.clone(),
                    path: full.clone(),
                    path_folded: fold_vietnamese(&full),
                    kind: SearchEntryKind::Application,
                });
            }
        }
    }

    // 4. Registry `App Paths` (HKLM & HKCU) for installed Windows executables (winword, excel, chrome, ...)
    collect_registry_app_paths(HKEY_LOCAL_MACHINE, &mut seen, &mut out);
    collect_registry_app_paths(HKEY_CURRENT_USER, &mut seen, &mut out);

    out
}

fn collect_registry_app_paths(root: HKEY, seen: &mut HashSet<String>, out: &mut Vec<IndexedItem>) {
    unsafe {
        let sub = to_wide(r"Software\Microsoft\Windows\CurrentVersion\App Paths");
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(root, PCWSTR(sub.as_ptr()), 0, KEY_READ, &mut hkey).is_err() {
            return;
        }
        let mut idx = 0u32;
        loop {
            let mut name_buf = [0u16; 256];
            let mut name_len = name_buf.len() as u32;
            let res = RegEnumKeyExW(
                hkey,
                idx,
                PWSTR(name_buf.as_mut_ptr()),
                &mut name_len,
                None,
                PWSTR::null(),
                None,
                None,
            );
            if res.is_err() {
                break;
            }
            idx += 1;

            let exe_name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
            let sub_w = to_wide(&exe_name);
            let mut app_key = HKEY::default();
            if RegOpenKeyExW(hkey, PCWSTR(sub_w.as_ptr()), 0, KEY_READ, &mut app_key).is_ok() {
                let mut reg_type = REG_SZ;
                let mut buf = [0u16; 520];
                let mut byte_len = (buf.len() * 2) as u32;
                let qres = RegQueryValueExW(
                    app_key,
                    PCWSTR::null(),
                    None,
                    Some(&mut reg_type),
                    Some(buf.as_mut_ptr() as *mut u8),
                    Some(&mut byte_len),
                );
                if qres.is_ok() && byte_len >= 4 {
                    let raw_path = from_wide_slice(&buf).trim().trim_matches('"').to_string();
                    if !raw_path.is_empty() && Path::new(&raw_path).exists() {
                        let friendly = Path::new(&raw_path)
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or(&exe_name)
                            .to_string();
                        let folded = fold_vietnamese(&friendly);
                        if seen.insert(folded.clone()) {
                            out.push(IndexedItem {
                                title: friendly,
                                title_folded: folded,
                                subtitle: raw_path.clone(),
                                path: raw_path.clone(),
                                path_folded: fold_vietnamese(&raw_path),
                                kind: SearchEntryKind::Application,
                            });
                        }
                    }
                }
                let _ = RegCloseKey(app_key);
            }
        }
        let _ = RegCloseKey(hkey);
    }
}

fn is_direct_windows_path(q: &str) -> bool {
    let b = q.as_bytes();
    (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':') || q.starts_with(r"\\")
}

fn query_direct_path(query: &str, max_results: usize) -> Vec<SearchResult> {
    let mut out = Vec::new();
    let p = Path::new(query);

    if p.exists() {
        out.push(SearchResult {
            title: p
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(query)
                .to_string(),
            subtitle: query.to_string(),
            path: query.to_string(),
            kind: if p.is_dir() {
                SearchEntryKind::Folder
            } else {
                SearchEntryKind::File
            },
            score: 2000,
        });
    }

    let (dir_to_read, prefix) = if p.is_dir() {
        (p.to_path_buf(), String::new())
    } else if let Some(parent) = p.parent() {
        let pref = p
            .file_name()
            .and_then(|s| s.to_str())
            .map(fold_vietnamese)
            .unwrap_or_default();
        (parent.to_path_buf(), pref)
    } else {
        return out;
    };

    if let Ok(rd) = fs::read_dir(&dir_to_read) {
        for ent in rd.flatten() {
            if out.len() >= max_results {
                break;
            }
            let ep = ent.path();
            let Some(name) = ep.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            let nf = fold_vietnamese(name);
            if !prefix.is_empty() && !nf.contains(&prefix) {
                continue;
            }
            let full = ep.to_string_lossy().into_owned();
            if full.eq_ignore_ascii_case(query) {
                continue;
            }
            let is_dir = ent.file_type().map_or(false, |t| t.is_dir());
            out.push(SearchResult {
                title: name.to_string(),
                subtitle: full.clone(),
                path: full,
                kind: if is_dir {
                    SearchEntryKind::Folder
                } else {
                    SearchEntryKind::File
                },
                score: if is_dir { 1100 } else { 1000 },
            });
        }
    }
    out
}

fn percent_encode_query(q: &str) -> String {
    let mut out = String::with_capacity(q.len() * 2);
    for b in q.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            b' ' => out.push('+'),
            other => {
                out.push('%');
                const HEX: &[u8; 16] = b"0123456789ABCDEF";
                out.push(HEX[(other >> 4) as usize] as char);
                out.push(HEX[(other & 0x0F) as usize] as char);
            }
        }
    }
    out
}
