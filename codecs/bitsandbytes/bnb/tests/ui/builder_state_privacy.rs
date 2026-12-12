//! Stateful finishes and transitions are controlled by the module defining the builder.
mod domain {
    /// Every caller starts here.
    #[derive(Default)]
    pub struct Start;

    /// Deriving Default for the state must not allow a caller to create this phase's builder.
    #[derive(Default)]
    pub struct Ready;

    /// A state-controlled wire value.
    #[derive(bnb::Builder)]
    #[builder(state = Start)]
    pub struct Item {
        /// Required payload byte.
        pub byte: u8,

        /// Set by the protocol's transition methods.
        #[builder(private, default, setter = "raw_kind")]
        pub kind: u8,
    }

    impl ItemBuilder<Ready> {
        pub fn build(self) -> Result<Item, bnb::BuilderError> {
            let (item, _) = self.assemble()?;
            Ok(item)
        }
    }
}

fn main() {
    let _ = domain::Item::builder().byte(1).build();
    let _ = domain::Item::builder().raw_kind(1);
    let _ = domain::Item::builder().assemble();
    let _ = domain::Item::builder().map_state(|_| domain::Ready);
    let _: domain::ItemBuilder<domain::Ready> = Default::default();
}
