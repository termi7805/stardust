fn main() {
    let mut meter = stardust_system::meter::Meter::default();
    let pid: u32 = std::env::args().nth(1).unwrap().parse().unwrap();
    println!("METER {:?}", meter.read(Some(pid)).unwrap().agents);
}
