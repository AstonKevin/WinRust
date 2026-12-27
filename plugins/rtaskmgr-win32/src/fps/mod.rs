//! Замер FPS игры на переднем плане по событиям Windows (ETW) о показе кадра: в игру ничего не внедряется.
//! DirectX 10-12 сообщает о кадре через DXGI, DirectX 9 — через D3D9, Vulkan и OpenGL видны только ядру графики (DxgKrnl).
mod stats;

use crate::{boost, etw::{self, Provider, Session}};
use std::{collections::HashMap, sync::Mutex, thread, time::{Duration, Instant}};
use windows_sys::{
    core::GUID,
    Win32::{Foundation::FILETIME, System::Diagnostics::Etw::{EVENT_HEADER_FLAG_32_BIT_HEADER, EVENT_RECORD}},
};
use winrust_common::{t, tf};

const DXGI: GUID = GUID::from_u128(0xca11c036_0102_4a2d_a6ad_f03cfed5d3c9);
const D3D9: GUID = GUID::from_u128(0x783aca0a_790e_4d7f_8451_aa850511c6b9);
const DXGKRNL: GUID = GUID::from_u128(0x802ec45a_1e99_4b83_9920_87c98277ba9d);
const DXGI_PRESENT_TEST: u32 = 1; // проверка, видно ли окно: кадра нет

/// shortcut: полчаса на 300 FPS это 4 МБ; дольше — считать на ходу, не храня кадры.
const LIMIT: Duration = Duration::from_secs(30 * 60);

/// Ядро видит и кадры DirectX, поэтому берётся, только когда точных событий нет.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Source {
    Dxgi,
    D3d9,
    Kernel,
}

struct Rec {
    session: Option<Session>,
    since: Instant,
    /// Программы, побывавшие впереди: только их кадры и храним.
    names: HashMap<u32, String>,
    front: Vec<(i64, u32)>,
    /// (процесс, источник, цепочка кадров) -> времена показа
    frames: HashMap<(u32, Source, u64), Vec<i64>>,
}

static REC: Mutex<Option<Rec>> = Mutex::new(None);
static LAST: Mutex<Option<String>> = Mutex::new(None);

/// Источник и цепочка кадров события; None — это не показ кадра.
fn frame_of(provider: &GUID, id: u16, data: &[u8], wide_ptr: bool) -> Option<(Source, u64)> {
    let size = if wide_ptr { 8 } else { 4 };
    let chain = || Some(data.get(..size)?.iter().rev().fold(0u64, |a, &b| a << 8 | b as u64));
    if etw::same(provider, &DXGI) && matches!(id, 42 | 55) {
        let flags = u32::from_le_bytes(data.get(size..size + 4)?.try_into().ok()?);
        return (flags & DXGI_PRESENT_TEST == 0).then_some((Source::Dxgi, chain()?));
    }
    if etw::same(provider, &D3D9) && id == 1 {
        return Some((Source::D3d9, chain()?));
    }
    (etw::same(provider, &DXGKRNL) && id == 184).then_some((Source::Kernel, 0))
}

unsafe extern "system" fn on_event(rec: *mut EVENT_RECORD) {
    let r = unsafe { &*rec };
    let data = if r.UserData.is_null() { &[][..] } else { unsafe { std::slice::from_raw_parts(r.UserData as *const u8, r.UserDataLength as usize) } };
    let h = &r.EventHeader;
    let Some((source, chain)) = frame_of(&h.ProviderId, h.EventDescriptor.Id, data, h.Flags as u32 & EVENT_HEADER_FLAG_32_BIT_HEADER == 0) else { return };
    if let Some(rec) = REC.lock().unwrap().as_mut() && rec.names.contains_key(&h.ProcessId) {
        rec.frames.entry((h.ProcessId, source, chain)).or_default().push(h.TimeStamp);
    }
}

fn now() -> i64 {
    let mut f = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    unsafe { windows_sys::Win32::System::SystemInformation::GetSystemTimePreciseAsFileTime(&mut f) };
    (f.dwHighDateTime as i64) << 32 | f.dwLowDateTime as i64
}

fn front_pid() -> u32 {
    use winapi::um::winuser::{GetForegroundWindow, GetWindowThreadProcessId};
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), &mut pid) };
    pid
}

/// Следит за передним окном, пока идёт замер: события кадров приходят с опозданием до секунды, поэтому смены хранятся со временем.
fn follow() {
    loop {
        let pid = front_pid();
        {
            let mut g = REC.lock().unwrap();
            let Some(rec) = g.as_mut().filter(|r| r.session.is_some()) else { return };
            if rec.since.elapsed() > LIMIT {
                drop(g);
                let _ = boost::start(boost::Id::Fps, false, vec![]);
                return;
            }
            if rec.front.last().is_none_or(|f| f.1 != pid) {
                rec.front.push((now(), pid));
                if pid != 0 && pid != std::process::id() {
                    rec.names.entry(pid).or_insert_with(|| winrust_common::proc::exe_path(pid).and_then(|p| Some(p.rsplit('\\').next()?.to_string())).unwrap_or_else(|| format!("PID {pid}")));
                }
            }
        }
        thread::sleep(Duration::from_millis(100));
    }
}

pub fn start() -> Result<String, String> {
    if REC.lock().unwrap().is_some() {
        return Err(t!("уже идёт", "already running", ar: "يعمل بالفعل", ja: "すでに実行中", pt: "já em execução", zh: "已在运行", es: "ya está en marcha", de: "läuft bereits", fr: "déjà en cours", tr: "zaten çalışıyor", tw: "已在執行", uk: "уже триває", pl: "już trwa").into());
    }
    let providers = [
        Provider { id: DXGI, keywords: 0x2, events: &[42, 55] },
        Provider { id: D3D9, keywords: 0x2, events: &[1] },
        Provider { id: DXGKRNL, keywords: 0x800_0000, events: &[184] },
    ];
    let session = etw::start("RTaskMgrFps", &providers, on_event).ok_or(t!("Windows не дала события о кадрах", "Windows did not provide the frame events", ar: "لم يوفّر Windows أحداث الإطارات", ja: "Windows からフレームのイベントを取得できませんでした", pt: "o Windows não forneceu os eventos de quadros", zh: "Windows 未提供帧事件", es: "Windows no dio los eventos de fotogramas", de: "Windows hat keine Bildereignisse geliefert", fr: "Windows n’a pas fourni les événements d’images", tr: "Windows kare olaylarını vermedi", tw: "Windows 未提供影格事件", uk: "Windows не надала події про кадри", pl: "Windows nie udostępnił zdarzeń klatek"))?;
    *REC.lock().unwrap() = Some(Rec { session: Some(session), since: Instant::now(), names: HashMap::new(), front: vec![], frames: HashMap::new() });
    thread::spawn(follow);
    Ok(t!("идёт. Поиграйте и нажмите «Выключить»", "running. Play, then press 'Disable'", ar: "يعمل. العب ثم اضغط «تعطيل»", ja: "測定中。プレイしてから「無効にする」を押してください", pt: "em andamento. Jogue e clique em \"Desativar\"", zh: "正在测量。游玩后点击“禁用”", es: "en marcha. Juega y pulsa «Deshabilitar»", de: "läuft. Spielen, dann „Deaktivieren“ drücken", fr: "en cours. Jouez, puis cliquez sur « Désactiver »", tr: "sürüyor. Oynayın, sonra \"Devre dışı bırak\" düğmesine basın", tw: "正在測量。遊玩後按「停用」", uk: "триває. Пограйте й натисніть «Вимкнути»", pl: "trwa. Zagraj, a potem naciśnij „Wyłącz”").into())
}

/// Программа с наибольшим числом кадров на переднем плане.
fn result(rec: &mut Rec) -> Option<(String, stats::Summary)> {
    // (кадры DXGI или D3D9, кадры глазами ядра); из цепочек одного источника — основная, а не мелкое окно
    let mut best: HashMap<u32, (Vec<f64>, Vec<f64>)> = HashMap::new();
    for (&(pid, source, _), times) in &mut rec.frames {
        let ms = stats::durations(times, &rec.front, pid);
        let e = best.entry(pid).or_default();
        let slot = if source == Source::Kernel { &mut e.1 } else { &mut e.0 };
        if ms.len() > slot.len() {
            *slot = ms;
        }
    }
    // у игры на Vulkan через DXGI может пройти лишь пара кадров оверлея: тогда верим ядру
    let (pid, ms) = best.into_iter().map(|(p, (exact, kernel))| (p, if exact.len() * 4 >= kernel.len() { exact } else { kernel })).max_by_key(|b| b.1.len())?;
    Some((rec.names.get(&pid)?.clone(), stats::summary(&ms)?))
}

fn clock(secs: f64) -> String {
    format!("{}:{:02}", secs as u64 / 60, secs as u64 % 60)
}

pub fn stop() -> Result<String, String> {
    let session = REC.lock().unwrap().as_mut().and_then(|r| r.session.take()).ok_or(t!("замер не идёт", "no measurement is running", ar: "لا يوجد قياس جارٍ", ja: "測定は実行されていません", pt: "nenhuma medição em andamento", zh: "没有正在进行的测量", es: "no hay ninguna medición en marcha", de: "es läuft keine Messung", fr: "aucune mesure en cours", tr: "süren bir ölçüm yok", tw: "沒有進行中的測量", uk: "замір не триває", pl: "żaden pomiar nie trwa"))?;
    let _ = etw::stop(session).join(); // последние кадры ещё в буферах
    let rec = REC.lock().unwrap().take();
    let (name, s) = rec.and_then(|mut r| result(&mut r)).ok_or(t!("слишком мало кадров: игра должна быть на переднем плане", "too few frames: the game must be in front", ar: "إطارات قليلة جدًا: يجب أن تكون اللعبة في المقدمة", ja: "フレームが少なすぎます: ゲームを前面に表示してください", pt: "quadros insuficientes: o jogo deve estar em primeiro plano", zh: "帧数太少：游戏必须位于前台", es: "muy pocos fotogramas: el juego debe estar en primer plano", de: "zu wenige Bilder: Das Spiel muss im Vordergrund sein", fr: "trop peu d’images : le jeu doit être au premier plan", tr: "çok az kare: oyun önde olmalı", tw: "影格太少：遊戲必須位於前景", uk: "замало кадрів: гра має бути на передньому плані", pl: "za mało klatek: gra musi być na pierwszym planie"))?;
    let (fps, low, n, time) = (s.fps.round(), s.low1.round(), s.stutters, clock(s.secs));
    let text = tf!("{name}: {fps} FPS, 1% худших {low}, рывков {n} (за {time})", "{name}: {fps} FPS, 1% low {low}, stutters {n} (in {time})", ar: "{name}: {fps} FPS، أسوأ 1%: {low}، التقطّعات {n} (خلال {time})", ja: "{name}: {fps} FPS、下位 1% {low}、カクつき {n} 回 ({time})", pt: "{name}: {fps} FPS, 1% pior {low}, engasgos {n} (em {time})", zh: "{name}：{fps} FPS，最低 1% {low}，卡顿 {n} 次（{time}）", es: "{name}: {fps} FPS, 1 % peor {low}, tirones {n} (en {time})", de: "{name}: {fps} FPS, 1 % Low {low}, Ruckler {n} (in {time})", fr: "{name} : {fps} FPS, 1 % bas {low}, saccades {n} (en {time})", tr: "{name}: {fps} FPS, en kötü %1 {low}, takılma {n} ({time} içinde)", tw: "{name}：{fps} FPS，最低 1% {low}，卡頓 {n} 次（{time}）", uk: "{name}: {fps} FPS, 1% найгірших {low}, ривків {n} (за {time})", pl: "{name}: {fps} FPS, 1% najgorszych {low}, przycięć {n} (w {time})");
    *LAST.lock().unwrap() = Some(text.clone());
    Ok(text)
}

/// Программа закрывается: сессия Windows сама не остановится.
pub fn abort() {
    if let Some(s) = REC.lock().unwrap().take().and_then(|r| r.session) {
        etw::stop(s);
    }
}

/// Для страницы «Ускорение»: что идёт сейчас или итог прошлого замера.
pub fn status() -> Option<String> {
    if let Some(r) = REC.lock().unwrap().as_ref() {
        let time = clock(r.since.elapsed().as_secs_f64());
        return Some(tf!("Идёт замер, {time}", "Measuring, {time}", ar: "جارٍ القياس، {time}", ja: "測定中、{time}", pt: "Medindo, {time}", zh: "正在测量，{time}", es: "Midiendo, {time}", de: "Messung läuft, {time}", fr: "Mesure en cours, {time}", tr: "Ölçülüyor, {time}", tw: "正在測量，{time}", uk: "Триває замір, {time}", pl: "Pomiar trwa, {time}"));
    }
    LAST.lock().unwrap().clone()
}

/// Замер без окна диспетчера: итог (или ошибка) в файл.
pub fn selftest(out: &str, secs: u64) {
    let r = start().and_then(|_| {
        thread::sleep(Duration::from_secs(secs));
        stop()
    });
    let _ = std::fs::write(out, r.unwrap_or_else(|e| format!("ERROR: {e}")));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_frame_events() {
        let mut d = 0x1122_3344_5566u64.to_le_bytes().to_vec();
        d.extend([0; 8]);
        assert!(frame_of(&DXGI, 42, &d, true) == Some((Source::Dxgi, 0x1122_3344_5566)));
        d[8] = 1;
        assert!(frame_of(&DXGI, 42, &d, true).is_none(), "проверочный показ");
        assert!(frame_of(&D3D9, 1, &d, false) == Some((Source::D3d9, 0x3344_5566)), "32-битная игра");
        assert!(frame_of(&DXGKRNL, 184, &[], true) == Some((Source::Kernel, 0)));
        assert!(frame_of(&DXGI, 42, &d[..5], true).is_none() && frame_of(&DXGI, 43, &d, true).is_none(), "обрезано; конец показа");
    }

    #[test]
    fn picks_the_game_and_the_exact_source() {
        let every = |ms: i64, n: i64| (0..n).map(|i| i * ms * 10_000).collect::<Vec<_>>();
        let mut rec = Rec {
            session: None,
            since: Instant::now(),
            names: HashMap::from([(7, "game.exe".into()), (9, "chat.exe".into())]),
            front: vec![(0, 7)],
            frames: HashMap::from([
                ((7, Source::Dxgi, 1), every(10, 500)),
                ((7, Source::Dxgi, 2), every(100, 50)),   // мелкое окно той же игры
                ((7, Source::Kernel, 0), every(5, 1000)), // те же кадры глазами ядра и ещё чужие
                ((9, Source::Dxgi, 1), every(2, 9000)),   // не впереди
            ]),
        };
        let (name, s) = result(&mut rec).unwrap();
        assert_eq!((name.as_str(), s.fps.round()), ("game.exe", 100.0));
        rec.frames.insert((7, Source::Dxgi, 1), every(10, 150)); // оверлей поверх Vulkan
        assert_eq!(result(&mut rec).unwrap().1.fps.round(), 200.0);
    }
}
