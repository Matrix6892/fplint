#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Draft,
    Reserved,
    Paid,
    Fulfilled,
    Cancelled,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    ZeroQuantity,
    InsufficientStock,
    InvalidTransition,
}
pub struct Order {
    state: State,
    available: u32,
    quantity: u32,
}
impl Order {
    pub fn new(available: u32, quantity: u32) -> Result<Self, Error> {
        todo!("construct order")
    }
    pub fn state(&self) -> State {
        self.state
    }
    pub fn available(&self) -> u32 {
        self.available
    }
    pub fn reserve(&mut self) -> Result<(), Error> {
        todo!("reserve")
    }
    pub fn pay(&mut self) -> Result<(), Error> {
        todo!("pay")
    }
    pub fn fulfill(&mut self) -> Result<(), Error> {
        todo!("fulfill")
    }
    pub fn cancel(&mut self) -> Result<(), Error> {
        todo!("cancel")
    }
}
