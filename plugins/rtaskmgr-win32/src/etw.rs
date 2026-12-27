//! ETW-сессия реального времени: общая часть для сети (`net`) и замера FPS (`fps`). Нужны права администратора.
use std::{ptr::null, thread::JoinHandle};
use windows_sys::{core::GUID, Win32::System::Diagnostics::Etw::*};

pub type Callback = unsafe extern "system" fn(*mut EVENT_RECORD);

/// Провайдер, маска ключевых слов и нужные номера событий (пусто — все).
pub struct Provider {
    pub id: GUID,
    pub keywords: u64,
    pub events: &'static [u16],
}

pub struct Session {
    handle: u64, // CONTROLTRACE_HANDLE.Value
    name: &'static str,
    reader: JoinHandle<()>,
}

pub fn same(a: &GUID, b: &GUID) -> bool {
    (a.data1, a.data2, a.data3, a.data4) == (b.data1, b.data2, b.data3, b.data4)
}

fn ctl(v: u64) -> CONTROLTRACE_HANDLE {
    CONTROLTRACE_HANDLE { Value: v }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// Буфер EVENT_TRACE_PROPERTIES + имя сессии сразу за структурой (так требует ETW).
fn props_buffer(name: &[u16]) -> Vec<u64> {
    let head = std::mem::size_of::<EVENT_TRACE_PROPERTIES>();
    let total = head + name.len() * 2;
    let mut buf = vec![0u64; total.div_ceil(8)];
    unsafe {
        let p = buf.as_mut_ptr() as *mut EVENT_TRACE_PROPERTIES;
        (*p).Wnode.BufferSize = total as u32;
        (*p).Wnode.Flags = WNODE_FLAG_TRACED_GUID;
        (*p).Wnode.ClientContext = 1; // QPC-время
        (*p).LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
        (*p).LoggerNameOffset = head as u32;
        std::ptr::copy_nonoverlapping(name.as_ptr(), (buf.as_mut_ptr() as *mut u8).add(head) as *mut u16, name.len());
    }
    buf
}

fn enable(handle: CONTROLTRACE_HANDLE, p: &Provider) -> bool {
    // EVENT_FILTER_EVENT_ID: FilterIn (u8), Reserved (u8), Count (u16), Events[]
    let mut ids = vec![1u16, p.events.len() as u16];
    ids.extend(p.events);
    let mut filter = EVENT_FILTER_DESCRIPTOR { Ptr: ids.as_ptr() as u64, Size: (ids.len() * 2) as u32, Type: EVENT_FILTER_TYPE_EVENT_ID };
    let mut params: ENABLE_TRACE_PARAMETERS = unsafe { std::mem::zeroed() };
    params.Version = ENABLE_TRACE_PARAMETERS_VERSION_2;
    params.EnableFilterDesc = &mut filter;
    params.FilterDescCount = 1;
    let params = if p.events.is_empty() { null() } else { &params as *const _ };
    unsafe { EnableTraceEx2(handle, &p.id, EVENT_CONTROL_CODE_ENABLE_PROVIDER, TRACE_LEVEL_INFORMATION as u8, p.keywords, 0, 0, params) == 0 }
}

/// Запускает сессию и поток-потребитель. None — не хватило прав или ETW недоступен.
pub fn start(session: &'static str, providers: &[Provider], callback: Callback) -> Option<Session> {
    let name = wide(session);
    let mut handle = ctl(0);
    unsafe {
        // сессия могла остаться от упавшего экземпляра — гасим её
        let mut stale = props_buffer(&name);
        ControlTraceW(ctl(0), name.as_ptr(), stale.as_mut_ptr() as *mut EVENT_TRACE_PROPERTIES, EVENT_TRACE_CONTROL_STOP);

        let mut props = props_buffer(&name);
        if StartTraceW(&mut handle, name.as_ptr(), props.as_mut_ptr() as *mut EVENT_TRACE_PROPERTIES) != 0 {
            return None;
        }
        if !providers.iter().all(|p| enable(handle, p)) {
            ControlTraceW(handle, null(), props.as_mut_ptr() as *mut EVENT_TRACE_PROPERTIES, EVENT_TRACE_CONTROL_STOP);
            return None;
        }
    }
    let reader = std::thread::spawn(move || unsafe {
        let mut logger = wide(session);
        let mut lf: EVENT_TRACE_LOGFILEW = std::mem::zeroed();
        lf.LoggerName = logger.as_mut_ptr();
        lf.Anonymous1.ProcessTraceMode = PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
        lf.Anonymous2.EventRecordCallback = Some(callback);
        let h = OpenTraceW(&mut lf);
        if h.Value != u64::MAX {
            ProcessTrace(&h, 1, null(), null()); // блокируется до остановки сессии
            CloseTrace(h);
        }
    });
    Some(Session { handle: handle.Value, name: session, reader })
}

/// Останавливает сессию. Поток-потребитель дочитает остаток и закончится: кому нужны последние события, ждёт его.
pub fn stop(s: Session) -> JoinHandle<()> {
    let mut props = props_buffer(&wide(s.name));
    unsafe { ControlTraceW(ctl(s.handle), null(), props.as_mut_ptr() as *mut EVENT_TRACE_PROPERTIES, EVENT_TRACE_CONTROL_STOP) };
    s.reader
}
