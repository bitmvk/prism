use std::sync::{
    LockResult, Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard,
};

pub fn even_if_poisoned<G>(acquired: LockResult<G>) -> G {
    acquired.unwrap_or_else(PoisonError::into_inner)
}

pub fn lock<T: ?Sized>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    even_if_poisoned(mutex.lock())
}

pub fn read<T: ?Sized>(shared: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    even_if_poisoned(shared.read())
}

pub fn write<T: ?Sized>(shared: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    even_if_poisoned(shared.write())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn panic_while_holding<T: Send + Sync + 'static>(shared: &Arc<T>, hold: fn(&T)) {
        let shared = shared.clone();
        let panicked = std::thread::spawn(move || hold(&shared)).join();
        assert!(panicked.is_err(), "the holder panics");
    }

    #[test]
    fn a_lock_whose_holder_panicked_still_gives_its_value() {
        let mutex = Arc::new(Mutex::new(7));
        panic_while_holding(&mutex, |m| {
            let _held = lock(m);
            panic!("under the mutex");
        });
        assert!(mutex.is_poisoned());
        assert_eq!(*lock(&mutex), 7);

        let shared = Arc::new(RwLock::new(7));
        panic_while_holding(&shared, |s| {
            let _held = write(s);
            panic!("under the write lock");
        });
        assert!(shared.is_poisoned());
        *write(&shared) += 1;
        assert_eq!(*read(&shared), 8);
    }
}
