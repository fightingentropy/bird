use super::{Batch, Item, Kind, Plan};
use std::{
    collections::HashSet,
    ffi::c_void,
    panic::{AssertUnwindSafe, catch_unwind},
    time::Duration,
};

unsafe extern "C" {
    fn bird_collect(
        ctx: *mut c_void,
        kind: u64,
        count: usize,
        cap: usize,
        capped: u64,
        resume: u64,
        focus: *const u8,
        len: usize,
    ) -> u64;
    fn birdpages_last_trap_code() -> i32;
}

trait Source {
    fn pull(&mut self, n: usize) -> anyhow::Result<usize>;
    fn cursor(&self) -> u64;
    fn field(&self, i: usize, col: u64) -> Option<&str>;
    fn take(&mut self, i: usize) -> bool;
}

struct Host<'a, T> {
    read: &'a mut dyn FnMut(usize, Option<String>, usize) -> Batch<T>,
    delay: Duration,
    pages: usize,
    cursor: Option<String>,
    previous: Option<String>,
    history: Option<HashSet<String>>,
    cursor_state: u64,
    page: Vec<Option<T>>,
    kept: Vec<T>,
}

impl<T: Item> Source for Host<'_, T> {
    fn pull(&mut self, n: usize) -> anyhow::Result<usize> {
        self.page.clear();
        if self.pages > 0 && !self.delay.is_zero() {
            std::thread::sleep(self.delay);
        }
        let (items, next) = (self.read)(n, self.cursor.clone(), self.pages)?;
        self.cursor_state = match &next {
            None => 0,
            Some(_) if next == self.cursor => 1,
            Some(c)
                if self
                    .history
                    .as_mut()
                    .is_some_and(|seen| !seen.insert(c.clone())) =>
            {
                2
            }
            Some(_) => 3,
        };
        if self.pages > 0 {
            self.previous = self.cursor.take();
        }
        self.cursor = next;
        self.pages += 1;
        self.page.extend(items.into_iter().map(Some));
        Ok(self.page.len())
    }
    fn cursor(&self) -> u64 {
        self.cursor_state
    }
    fn field(&self, i: usize, col: u64) -> Option<&str> {
        let row = self.page.get(i)?.as_ref()?;
        match col {
            0 => Some(row.item_key()),
            1 => row.conversation(),
            2 => row.parent(),
            _ => None,
        }
    }
    fn take(&mut self, i: usize) -> bool {
        let Some(row) = self.page.get_mut(i).and_then(Option::take) else {
            return false;
        };
        self.kept.push(row);
        true
    }
}

// A single synchronous export borrows this context exclusively. No thread
// locals, global handles or pointers survive a call. The separate paging
// runtime permits the transport callback to use the Blood response parser.
struct Call<'a> {
    source: &'a mut dyn Source,
    error: Option<anyhow::Error>,
    news: bool,
    tab_error: Option<anyhow::Error>,
}

#[unsafe(no_mangle)]
extern "C" fn bird_page_fetch(call: &mut Call<'_>, n: usize) -> usize {
    if n == 0 || call.error.is_some() {
        return 0;
    }
    match catch_unwind(AssertUnwindSafe(|| call.source.pull(n))) {
        Ok(Ok(size)) => return size + 1,
        // News can still succeed if a different tab has results. A panic
        // or controller failure is always fatal, even on that path.
        Ok(Err(error)) if call.news => call.tab_error = Some(error),
        Ok(Err(error)) => call.error = Some(error),
        Err(_) => call.error = Some(anyhow::anyhow!("Page reader stopped unexpectedly")),
    }
    0
}
#[unsafe(no_mangle)]
extern "C" fn bird_page_cursor(call: &Call<'_>) -> u64 {
    call.source.cursor()
}
#[unsafe(no_mangle)]
extern "C" fn bird_page_take(call: &mut Call<'_>, i: usize) -> u64 {
    call.source.take(i).into()
}
#[unsafe(no_mangle)]
unsafe extern "C" fn bird_page_field(
    call: &Call<'_>,
    i: usize,
    col: u64,
    dst: *mut u8,
    cap: usize,
) -> usize {
    let Some(s) = call.source.field(i, col) else {
        return 0;
    };
    if s.len() <= cap && !s.is_empty() {
        // SAFETY: the controller supplies an exclusive slice. No field points
        // into the destination, and the borrowed row lives through this copy.
        unsafe {
            std::ptr::copy_nonoverlapping(s.as_ptr(), dst, s.len());
        }
    }
    s.len() + 1
}

pub(crate) fn collect<T: Item>(
    plan: Plan<'_>,
    mut read: impl FnMut(usize, Option<String>, usize) -> Batch<T>,
) -> Batch<T> {
    let history = (plan.kind == Kind::Bookmarks).then(|| plan.cursor.iter().cloned().collect());
    let resume = plan.cursor.is_some();
    let mut host = Host {
        read: &mut read,
        delay: plan.delay,
        pages: 0,
        cursor: plan.cursor,
        previous: None,
        history,
        cursor_state: 0,
        page: vec![],
        kept: vec![],
    };
    let mut ctx = Call {
        source: &mut host,
        error: None,
        news: plan.kind == Kind::News,
        tab_error: None,
    };
    // SAFETY: the controller accesses ctx only in the callbacks above and
    // borrows the focus bytes until it returns. One controller per request.
    let result = unsafe {
        bird_collect(
            std::ptr::from_mut(&mut ctx).cast(),
            plan.kind as u64,
            plan.count,
            plan.max.unwrap_or_default(),
            plan.max.is_some().into(),
            resume.into(),
            plan.focus.as_ptr(),
            plan.focus.len(),
        )
    };
    if let Some(err) = ctx.error {
        return Err(err);
    }
    // SAFETY: thread-local error state for the controller that just returned.
    anyhow::ensure!(
        unsafe { birdpages_last_trap_code() } == 0,
        "Page controller failed"
    );
    let next = match result {
        1 => None,
        2 => host.cursor,
        3 => host.previous,
        4 if plan.kind == Kind::News => {
            return Err(ctx
                .tab_error
                .unwrap_or_else(|| anyhow::anyhow!("No news items found")));
        }
        _ => anyhow::bail!("Invalid page selection"),
    };
    Ok((host.kept, next))
}
