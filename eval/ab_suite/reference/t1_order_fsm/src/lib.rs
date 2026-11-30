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
        if quantity == 0 {
            return Err(Error::ZeroQuantity);
        }
        Ok(Self {
            state: State::Draft,
            available,
            quantity,
        })
    }
    pub fn state(&self) -> State {
        self.state
    }
    pub fn available(&self) -> u32 {
        self.available
    }
    pub fn reserve(&mut self) -> Result<(), Error> {
        if self.state != State::Draft {
            return Err(Error::InvalidTransition);
        }
        self.available = self
            .available
            .checked_sub(self.quantity)
            .ok_or(Error::InsufficientStock)?;
        self.state = State::Reserved;
        Ok(())
    }
    pub fn pay(&mut self) -> Result<(), Error> {
        if self.state != State::Reserved {
            return Err(Error::InvalidTransition);
        }
        self.state = State::Paid;
        Ok(())
    }
    pub fn fulfill(&mut self) -> Result<(), Error> {
        if self.state != State::Paid {
            return Err(Error::InvalidTransition);
        }
        self.state = State::Fulfilled;
        Ok(())
    }
    pub fn cancel(&mut self) -> Result<(), Error> {
        match self.state {
            State::Fulfilled => return Err(Error::InvalidTransition),
            State::Paid | State::Reserved => self.available += self.quantity,
            State::Draft | State::Cancelled => (),
        };
        self.state = State::Cancelled;
        Ok(())
    }
}
