use std::net::IpAddr;
struct Local;
impl Local { fn nowhere() {} }
pub fn inspect(ip: IpAddr) -> bool { Local::nowhere(); ip.is_loopback() }
