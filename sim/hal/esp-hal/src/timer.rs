pub mod timg {
    use core::marker::PhantomData;

    pub struct Timer<'d>(PhantomData<&'d mut ()>);

    pub struct TimerGroup<'d, T> {
        pub timer0: Timer<'d>,
        pub timer1: Timer<'d>,
        _group: PhantomData<T>,
    }

    impl<'d, T> TimerGroup<'d, T> {
        pub fn new(_group: T) -> Self {
            Self {
                timer0: Timer(PhantomData),
                timer1: Timer(PhantomData),
                _group: PhantomData,
            }
        }
    }
}
