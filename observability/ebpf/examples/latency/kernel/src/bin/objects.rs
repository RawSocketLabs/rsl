//! Allocate objects, keep them in lists, trees and pointers, and hold tasks
//! and cgroups of the kernel.

#![no_std]
#![no_main]

use core::mem::offset_of;
use core::ops::ControlFlow;

use rsl_ebpf::producer::context::{BtfTracePoint, Classifier, Context, Verdict};
use rsl_ebpf::producer::maps::Slot;
use rsl_ebpf::producer::{
    Array, HashMap, KernelPtr, TaskStorage, Update, each, field, map, pid_tgid, rcu, syscall, task,
    tc, tp_btf,
};
use rsl_ebpf::{
    Cgroup, Kept, List, ListNode, Owned, PerCpu, Plain, RefCount, SpinLock, Task, Tree, TreeNode,
    Untracked, UserPage,
};

#[path = "../notes.rs"]
mod notes;

#[macro_use]
#[path = "../checks.rs"]
mod checks;

use checks::{Checked, done};

rsl_ebpf::object!(license: "GPL");

/// An object that can be in one list.
#[derive(Clone, Copy, Default, Plain)]
#[repr(C)]
struct Job {
    cost: u64,
    node: ListNode,
    owner: u32,
    tries: u32,
}

#[derive(Clone, Copy, Default, Plain)]
#[repr(C)]
struct Backlog {
    waiting: u32,
    lock: SpinLock,
    jobs: List<Job>,
}

#[map]
static BACKLOG: Array<Backlog> = Array::new(1);

/// Nobody allocates one, so Linux does not learn about the list below.
#[derive(Clone, Copy, Default, Plain)]
#[repr(C)]
struct Never {
    node: ListNode,
}

#[derive(Clone, Copy, Default, Plain)]
#[repr(C)]
struct Spare {
    uses: u32,
    lock: SpinLock,
    list: List<Never>,
}

#[map]
static SPARE: Array<Spare> = Array::new(1);

#[inline(always)]
fn job(cost: u64) -> Option<Owned<Job>> {
    Owned::new(&Job {
        cost,
        owner: 7,
        ..Job::default()
    })
}

#[syscall]
fn lists() {
    done(0, listing());
}

#[inline(always)]
fn listing() -> Checked {
    let backlog = some!(BACKLOG.slot(0)).parts();
    let first = some!(job(1));
    check!(first.parts().cost.get() == 1 && first.parts().owner.get() == 7);
    first.parts().cost.add(10);
    good!(backlog.lock.with(|| backlog.jobs.push_back(first)));
    let second = some!(job(2));
    good!(backlog.lock.with(|| backlog.jobs.push_back(second)));
    let third = some!(job(3));
    good!(backlog.lock.with(|| backlog.jobs.push_front(third)));

    // The order is 3, 11, 2 now.
    let ends = backlog.lock.with(|| {
        let front = backlog.jobs.front()?.parts().cost.get();
        Some(front << 8 | backlog.jobs.back()?.parts().cost.get())
    });
    check!(some!(ends) == 3 << 8 | 2);
    let last = some!(backlog.lock.with(|| backlog.jobs.pop_back()));
    check!(last.parts().cost.get() == 2);
    drop(last);
    for cost in [3, 11] {
        let next = some!(backlog.lock.with(|| backlog.jobs.pop_front()));
        check!(next.parts().cost.get() == cost);
    }
    check!(backlog.lock.with(|| backlog.jobs.pop_front()).is_none());

    let spare = some!(SPARE.slot(0)).parts();
    spare.lock.with(|| spare.uses.set(1));

    // One stays, for the map to release.
    let left = some!(job(4));
    good!(backlog.lock.with(|| backlog.jobs.push_front(left)));
    Ok(())
}

#[syscall]
fn between() {
    done(1, inserting());
}

#[inline(always)]
fn inserting() -> Checked {
    let backlog = some!(BACKLOG.slot(0)).parts();
    good!(each(0..8, |_| {
        match backlog.lock.with(|| backlog.jobs.pop_front()) {
            Some(old) => {
                drop(old);
                ControlFlow::Continue(())
            }
            None => ControlFlow::Break(()),
        }
    }));
    check!(backlog.lock.with(|| backlog.jobs.is_empty()));
    let (first, last, middle) = (some!(job(1)), some!(job(3)), some!(job(2)));
    good!(backlog.lock.with(|| backlog.jobs.push_back(first)));
    good!(backlog.lock.with(|| backlog.jobs.push_back(last)));
    good!(backlog.lock.with(|| {
        match backlog.jobs.front() {
            Some(front) => backlog.jobs.insert_after(front, middle),
            None => {
                let _ = backlog.jobs.push_back(middle);
                Err(-1)
            }
        }
    }));
    let ends = backlog.lock.with(|| {
        let front = backlog.jobs.front()?;
        let back = backlog.jobs.back()?;
        Some(
            backlog.jobs.is_first(front)
                && backlog.jobs.is_last(back)
                && !backlog.jobs.is_last(front),
        )
    });
    check!(some!(ends));
    let removed = backlog
        .lock
        .with(|| backlog.jobs.remove(backlog.jobs.back()?));
    check!(some!(removed).parts().cost.get() == 3);
    for cost in [1, 2] {
        let next = some!(backlog.lock.with(|| backlog.jobs.pop_front()));
        check!(next.parts().cost.get() == cost);
    }
    Ok(())
}

/// An object that can be in two lists and a tree at the same time.
#[derive(Clone, Copy, Default, Plain)]
#[repr(C)]
struct Entry {
    by_age: ListNode,
    by_owner: ListNode,
    by_size: TreeNode,
    owners: RefCount,
    size: u32,
}

#[derive(Clone, Copy, Default, Plain)]
#[repr(C)]
struct Cache {
    ages: List<Entry, { offset_of!(Entry, by_age) }>,
    owned: List<Entry, { offset_of!(Entry, by_owner) }>,
    sizes: Tree<Entry>,
    lock: SpinLock,
    used: u32,
}

#[map]
static CACHE: HashMap<u32, Cache> = HashMap::new(4);

#[tc]
fn trees(ctx: Context<Classifier>) -> Verdict<Classifier> {
    done(2, growing());
    ctx.pass()
}

#[inline(always)]
fn smaller(a: Slot<Entry>, b: Slot<Entry>) -> bool {
    a.parts().size.get() < b.parts().size.get()
}

#[inline(always)]
fn growing() -> Checked {
    good!(CACHE.update(&1, &Cache::default(), Update::Any));
    let cache = some!(CACHE.slot(&1)).parts();
    for size in [20, 10, 30] {
        let entry = some!(Owned::new(&Entry {
            size,
            ..Entry::default()
        }));
        let aged = some!(entry.share());
        let owned = some!(entry.share());
        good!(cache.lock.with(|| cache.sizes.add(entry, smaller)));
        good!(cache.lock.with(|| cache.ages.push_back(aged)));
        good!(cache.lock.with(|| cache.owned.push_front(owned)));
    }
    let around = cache.lock.with(|| {
        let root = cache.sizes.root()?;
        let left = cache.sizes.left(root)?.parts().size.get();
        let right = cache.sizes.right(root)?.parts().size.get();
        Some((left, root.parts().size.get(), right))
    });
    check!(some!(around) == (10, 20, 30));

    // Take the oldest one out of the tree too, by its place in the list.
    let oldest = some!(cache.lock.with(|| cache.ages.pop_front()));
    check!(oldest.parts().size.get() == 20);
    let same = some!(cache.lock.with(|| cache.sizes.remove(*oldest)));
    check!(same.parts().size.get() == 20);
    drop((oldest, same));

    let first = cache
        .lock
        .with(|| Some(cache.sizes.first()?.parts().size.get()));
    check!(some!(first) == 10);
    for size in [10, 30] {
        let next = some!(cache.lock.with(|| cache.sizes.pop_first()));
        check!(next.parts().size.get() == size);
    }
    check!(cache.lock.with(|| cache.sizes.pop_first()).is_none());
    let newest = some!(cache.lock.with(|| cache.owned.pop_front()));
    check!(newest.parts().size.get() == 30);
    drop(newest);

    // The map hands out the memory of a deleted entry again with its lists as
    // they were, so empty them first.
    for size in [10, 30] {
        let left = some!(cache.lock.with(|| cache.ages.pop_front()));
        check!(left.parts().size.get() == size);
    }
    for size in [20, 10] {
        let left = some!(cache.lock.with(|| cache.owned.pop_back()));
        check!(left.parts().size.get() == size);
    }
    good!(CACHE.delete(&1));
    Ok(())
}

/// An object with a list of its own.
#[derive(Clone, Copy, Default, Plain)]
#[repr(C)]
struct Shelf {
    books: List<Job>,
    lock: SpinLock,
    number: u32,
    keeper: Kept<Task>,
}

#[derive(Clone, Copy, Default, Plain)]
#[repr(C)]
struct Hits {
    count: u64,
    last: [u32; 2],
}

/// A value with every kind of pointer, two of them in an array.
#[derive(Clone, Copy, Default, Plain)]
#[repr(C)]
struct Watched {
    since: u64,
    task: Kept<Task>,
    group: Kept<Cgroup>,
    hits: Kept<PerCpu<Hits>>,
    shelf: Kept<Owned<Shelf>>,
    jobs: [Kept<Owned<Job>>; 2],
    seen: Untracked<Task>,
}

#[map]
static WATCHED: HashMap<u32, Watched> = HashMap::new(4);

#[syscall]
fn pointers() {
    done(3, pointing());
}

#[inline(always)]
fn pointing() -> Checked {
    let pid = pid_tgid() as u32;
    good!(WATCHED.update(&1, &Watched::default(), Update::Any));
    let watched = some!(WATCHED.slot(&1)).parts();

    let task = some!(Task::from_pid(pid as i32));
    check!(rcu(|| watched.task.load().is_none()));
    check!(watched.task.replace(task).is_none());
    let seen = rcu(|| {
        let task = watched.task.load()?;
        Some(task.load(field!(task_struct.pid: i32)))
    });
    check!(some!(seen) == pid as i32);
    let before = some!(watched.task.replace(some!(Task::from_pid(1))));
    check!(before.pointer().load(field!(task_struct.pid: i32)) == pid as i32);

    let first = some!(watched.jobs.at(0));
    check!(first.replace(some!(job(5))).is_none());
    let second = some!(watched.jobs.at(1));
    check!(second.replace(some!(job(6))).is_none());
    let cost = rcu(|| Some(first.load()?.parts().cost.get()));
    check!(some!(cost) == 5);
    check!(some!(second.take()).parts().cost.get() == 6);
    check!(second.take().is_none());
    Ok(())
}

#[syscall]
fn copies() {
    done(4, copying());
}

#[inline(always)]
fn copying() -> Checked {
    let watched = some!(WATCHED.slot(&1)).parts();
    drop(watched.hits.replace(some!(PerCpu::new())));
    let total = rcu(|| {
        let hits = watched.hits.load()?;
        let initial = Hits {
            count: 3,
            last: [4, 5],
        };
        hits.fill(&initial).ok()?;
        hits.here().parts().count.add(1);
        let mut total = 0;
        for cpu in 0..2 {
            let copy = hits.on(cpu)?.parts();
            total += copy.count.get() + u64::from(copy.last.at(1)?.get());
        }
        Some(total)
    });
    check!(some!(total) == 17);
    Ok(())
}

#[syscall]
fn nested() {
    done(5, nesting());
}

#[inline(always)]
fn nesting() -> Checked {
    let watched = some!(WATCHED.slot(&1)).parts();
    let shelf = some!(Owned::new(&Shelf::default()));
    let parts = shelf.parts();
    let book = some!(job(8));
    good!(parts.lock.with(|| parts.books.push_back(book)));
    check!(parts.keeper.replace(some!(Task::from_pid(1))).is_none());
    check!(watched.shelf.replace(shelf).is_none());
    let shelf = some!(watched.shelf.take());
    let parts = shelf.parts();
    let book = some!(parts.lock.with(|| parts.books.pop_front()));
    check!(book.parts().cost.get() == 8);

    // Freeing the shelf releases what is in it.
    good!(parts.lock.with(|| parts.books.push_back(book)));
    Ok(())
}

/// Note a task when it runs, and hold it and its cgroup.
#[tp_btf(sched_process_fork)]
fn forked(_: Context<BtfTracePoint>, parent: KernelPtr<u8>) {
    if parent.load(field!(task_struct.tgid: i32)) == (pid_tgid() >> 32) as i32 {
        done(6, holding(parent));
    }
}

#[inline(always)]
fn holding(parent: KernelPtr<u8>) -> Checked {
    let watched = some!(WATCHED.slot(&1)).parts();
    check!(watched.seen.load().is_none());
    watched.seen.set(parent);
    let seen = some!(watched.seen.load());
    let pid = parent.load(field!(task_struct.pid: i32));
    check!(seen.load(field!(task_struct.pid: i32)) == pid);
    watched.seen.clear();
    check!(watched.seen.load().is_none());

    let task = some!(Task::hold(parent));
    check!(some!(Task::from_vpid(pid)).pointer().address() == task.pointer().address());
    drop(watched.task.replace(task));
    Ok(())
}

/// ID of the root of the second version.
const ROOT: u64 = 1;

#[syscall]
fn groups() {
    done(7, grouping());
}

#[inline(always)]
fn grouping() -> Checked {
    let watched = some!(WATCHED.slot(&1)).parts();
    let root = some!(Cgroup::from_id(ROOT));
    let current = some!(Task::from_pid(pid_tgid() as i32));
    check!(current.is_under(&root));
    let same = some!(root.ancestor(0));
    check!(root.ancestor(1).is_none());
    check!(same.pointer().address() == root.pointer().address());
    check!(watched.group.replace(root).is_none());
    let held = rcu(|| Some(Cgroup::hold(watched.group.load()?).is_some()));
    check!(some!(held));
    check!(watched.group.take().is_some());
    check!(current.cgroup1(0).is_none());
    Ok(())
}

/// Memory that the host shares.
#[derive(Clone, Copy, Default, Plain)]
#[repr(C)]
struct Counts {
    hits: u64,
    limit: u64,
}

#[derive(Clone, Copy, Default, Plain)]
#[repr(C)]
struct Thread {
    calls: u64,
    counts: UserPage<Counts>,
    note: Kept<Owned<Job>>,
}

#[map]
static THREADS: TaskStorage<Thread> = TaskStorage::new();

#[syscall]
fn sharing() {
    done(8, using());
}

#[inline(always)]
fn using() -> Checked {
    let thread = some!(THREADS.slot(task::<u8>())).parts();
    thread.calls.add(1);
    let counts = some!(thread.counts.load()).parts();
    check!(counts.limit.get() == 9);
    counts.hits.add(2);
    drop(thread.note.replace(some!(job(1))));
    Ok(())
}
