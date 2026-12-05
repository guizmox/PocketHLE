//! NE2000 I/O behaviour built from the DP8390D register specification.
//! Ethernet frames at the host boundary exclude the FCS.
#![forbid(unsafe_code)]

const RAM_START: usize = 0x4000;
const RAM_SIZE: usize = 0x4000;
const DATA_PORT: u8 = 0x10;
const RESET_PORT: u8 = 0x1f;

const STOP: u8 = 0x01;
const START: u8 = 0x02;
const TRANSMIT: u8 = 0x04;
const DMA_READ: u8 = 0x08;
const DMA_WRITE: u8 = 0x10;
const DMA_ABORT: u8 = 0x20;
const DMA_MODE: u8 = 0x38;

const ISR_RX: u8 = 0x01;
const ISR_TX: u8 = 0x02;
const ISR_TX_ERROR: u8 = 0x08;
const ISR_OVERFLOW: u8 = 0x10;
const ISR_DMA_DONE: u8 = 0x40;
const ISR_RESET: u8 = 0x80;

const MIN_ETHERNET_FRAME: usize = 60;
const MAX_ETHERNET_FRAME: usize = 1518;
const RING_PAGE_SIZE: usize = 256;
const RING_HEADER_SIZE: usize = 4;
const FCS_SIZE: usize = 4;

pub struct Ne2000 {
    ram: Box<[u8]>,
    prom: [u8; 32],
    command: u8,
    ring_start: u8,
    ring_end: u8,
    boundary: u8,
    current: u8,
    transmit_page: u8,
    transmit_count: u16,
    transmit_status: u8,
    remote_start: u16,
    remote_address: u16,
    remote_count: u16,
    interrupt_status: u8,
    interrupt_mask: u8,
    receive_config: u8,
    transmit_config: u8,
    data_config: u8,
    receive_status: u8,
    station_address: [u8; 6],
    multicast: [u8; 8],
}

impl Ne2000 {
    pub fn new(mac: [u8; 6]) -> Self {
        let mut prom = [0; 32];
        for (pair, byte) in prom.chunks_exact_mut(2).zip(mac) {
            pair.fill(byte);
        }
        prom[28..].fill(0x57);
        Self {
            ram: vec![0; RAM_SIZE].into_boxed_slice(),
            prom,
            command: STOP | DMA_ABORT,
            ring_start: 0,
            ring_end: 0,
            boundary: 0,
            current: 0,
            transmit_page: 0,
            transmit_count: 0,
            transmit_status: 0,
            remote_start: 0,
            remote_address: 0,
            remote_count: 0,
            interrupt_status: ISR_RESET,
            interrupt_mask: 0,
            receive_config: 0,
            transmit_config: 0,
            data_config: 0,
            receive_status: 0,
            station_address: [0; 6],
            multicast: [0; 8],
        }
    }

    pub fn irq_asserted(&self) -> bool {
        self.interrupt_status & self.interrupt_mask & 0x7f != 0
    }

    pub fn read8(&mut self, port: u8) -> u8 {
        match port {
            0 => self.command,
            DATA_PORT..=0x17 => self.remote_read(),
            RESET_PORT => {
                self.command = STOP | DMA_ABORT;
                self.remote_count = 0;
                self.interrupt_status = ISR_RESET;
                0
            }
            1..=15 => self.read_register(port),
            _ => 0xff,
        }
    }

    fn read_register(&self, port: u8) -> u8 {
        match (self.command >> 6, port) {
            (0, 3) | (2, 3) => self.boundary,
            (0, 4) => self.transmit_status,
            (0, 5 | 6 | 13..=15) => 0,
            (0, 7) => self.interrupt_status,
            (0, 8) => self.remote_address as u8,
            (0, 9) => (self.remote_address >> 8) as u8,
            (0, 12) => self.receive_status,
            (1, 1..=6) => self.station_address[usize::from(port - 1)],
            (1, 7) => self.current,
            (1, 8..=15) => self.multicast[usize::from(port - 8)],
            (2, 1) => self.ring_start,
            (2, 2) => self.ring_end,
            (2, 4) => self.transmit_page,
            (2, 12) => self.receive_config,
            (2, 13) => self.transmit_config,
            (2, 14) => self.data_config,
            (2, 15) => self.interrupt_mask,
            _ => 0xff,
        }
    }

    pub fn read16_data(&mut self) -> u16 {
        u16::from_le_bytes([self.remote_read(), self.remote_read()])
    }

    pub fn write8(&mut self, port: u8, value: u8) -> Option<Vec<u8>> {
        match port {
            0 => return self.write_command(value),
            DATA_PORT..=0x17 => self.remote_write(value),
            1..=15 => self.write_register(port, value),
            _ => {}
        }
        None
    }

    pub fn write16_data(&mut self, value: u16) {
        for byte in value.to_le_bytes() {
            self.remote_write(byte);
        }
    }

    fn write_register(&mut self, port: u8, value: u8) {
        match (self.command >> 6, port) {
            (0, 1) => self.ring_start = value,
            (0, 2) => self.ring_end = value,
            (0, 3) => self.boundary = value,
            (0, 4) => self.transmit_page = value,
            (0, 5) => set_low(&mut self.transmit_count, value),
            (0, 6) => set_high(&mut self.transmit_count, value),
            (0, 7) => self.interrupt_status &= !(value & 0x7f),
            (0, 8) => set_low(&mut self.remote_start, value),
            (0, 9) => set_high(&mut self.remote_start, value),
            (0, 10) => set_low(&mut self.remote_count, value),
            (0, 11) => set_high(&mut self.remote_count, value),
            (0, 12) => self.receive_config = value & 0x3f,
            (0, 13) => self.transmit_config = value & 0x1f,
            (0, 14) => self.data_config = value & 0x7f,
            (0, 15) => self.interrupt_mask = value & 0x7f,
            (1, 1..=6) => self.station_address[usize::from(port - 1)] = value,
            (1, 7) => self.current = value,
            (1, 8..=15) => self.multicast[usize::from(port - 8)] = value,
            _ => {}
        }
    }

    fn write_command(&mut self, value: u8) -> Option<Vec<u8>> {
        self.command = value & !TRANSMIT;
        if value & STOP != 0 {
            self.interrupt_status |= ISR_RESET;
        } else if value & START != 0 {
            self.interrupt_status &= !ISR_RESET;
        }
        if matches!(value & DMA_MODE, DMA_READ | DMA_WRITE) {
            self.remote_address = self.remote_start;
            if self.remote_count == 0 && value & (START | STOP) == START {
                self.interrupt_status |= ISR_DMA_DONE;
            }
        }
        if value & (TRANSMIT | START | STOP) == TRANSMIT | START {
            return self.transmit();
        }
        None
    }

    fn remote_read(&mut self) -> u8 {
        if self.command & DMA_MODE != DMA_READ || self.remote_count == 0 {
            return 0xff;
        }
        let address = usize::from(self.remote_address);
        let value = self.prom.get(address).copied().unwrap_or_else(|| {
            address
                .checked_sub(RAM_START)
                .and_then(|offset| self.ram.get(offset))
                .copied()
                .unwrap_or(0xff)
        });
        self.advance_remote_dma();
        value
    }

    fn remote_write(&mut self, value: u8) {
        if self.command & DMA_MODE != DMA_WRITE || self.remote_count == 0 {
            return;
        }
        if let Some(byte) = usize::from(self.remote_address)
            .checked_sub(RAM_START)
            .and_then(|offset| self.ram.get_mut(offset))
        {
            *byte = value;
        }
        self.advance_remote_dma();
    }

    fn advance_remote_dma(&mut self) {
        let next = self.remote_address.wrapping_add(1);
        self.remote_address =
            if self.ring_start < self.ring_end && next == u16::from(self.ring_end) << 8 {
                u16::from(self.ring_start) << 8
            } else {
                next
            };
        self.remote_count -= 1;
        if self.remote_count == 0 {
            self.interrupt_status |= ISR_DMA_DONE;
        }
    }

    fn transmit(&mut self) -> Option<Vec<u8>> {
        let start = usize::from(self.transmit_page) * RING_PAGE_SIZE;
        let size = usize::from(self.transmit_count);
        let packet = start
            .checked_sub(RAM_START)
            .and_then(|offset| self.ram.get(offset..offset + size))
            .filter(|_| (14..=MAX_ETHERNET_FRAME).contains(&size));
        let Some(packet) = packet else {
            self.transmit_status = 8; // abort
            self.interrupt_status |= ISR_TX_ERROR;
            return None;
        };
        let mut packet = packet.to_vec();
        packet.resize(packet.len().max(MIN_ETHERNET_FRAME), 0);
        self.transmit_status = 1;
        self.interrupt_status |= ISR_TX;
        match (self.transmit_config >> 1) & 3 {
            0 => Some(packet),
            1 => {
                self.receive_frame(&packet, true);
                None
            }
            _ => None,
        }
    }

    pub fn receive(&mut self, frame: &[u8]) -> bool {
        self.receive_frame(frame, false)
    }

    fn receive_frame(&mut self, frame: &[u8], loopback: bool) -> bool {
        let ring_start = usize::from(self.ring_start) * RING_PAGE_SIZE;
        let ring_end = usize::from(self.ring_end) * RING_PAGE_SIZE;
        let ring = self.ring_start..self.ring_end;
        if self.command & (STOP | START) != START
            || self.receive_config & 0x20 != 0
            || (!loopback && self.transmit_config & 6 != 0)
            || ring_start < RAM_START
            || ring_end > RAM_START + RAM_SIZE
            || !ring.contains(&self.current)
            || !ring.contains(&self.boundary)
            || !(14..=MAX_ETHERNET_FRAME).contains(&frame.len())
            || !self.accepts_destination(&frame[..6])
        {
            return false;
        }
        let frame_size = frame.len().max(MIN_ETHERNET_FRAME);
        let packet_size = frame_size + FCS_SIZE;
        let pages = (packet_size + RING_HEADER_SIZE).div_ceil(RING_PAGE_SIZE);
        let ring_pages = usize::from(self.ring_end - self.ring_start);
        let current = usize::from(self.current - self.ring_start);
        let boundary = usize::from(self.boundary - self.ring_start);
        let available = (boundary + ring_pages - current) % ring_pages;
        if pages >= available {
            self.interrupt_status |= ISR_OVERFLOW;
            return false;
        }
        let next = self.ring_start + ((current + pages) % ring_pages) as u8;
        let count = (packet_size as u16).to_le_bytes();
        self.receive_status = 1 | (frame[0] & 1) << 5;
        let header = [self.receive_status, next, count[0], count[1]];
        let padding = [0; MIN_ETHERNET_FRAME];
        let padding = &padding[..frame_size - frame.len()];
        let fcs = (!ethernet_crc(frame.iter().chain(padding).copied())).to_le_bytes();
        let data = header.iter().chain(frame).chain(padding).chain(&fcs);

        for (index, byte) in data.enumerate() {
            let address = ring_start + (current * RING_PAGE_SIZE + index) % (ring_end - ring_start);
            self.ram[address - RAM_START] = *byte;
        }
        self.current = next;
        self.interrupt_status |= ISR_RX;
        true
    }

    fn accepts_destination(&self, address: &[u8]) -> bool {
        if self.receive_config & 0x10 != 0 || address == self.station_address {
            return true;
        }
        if address == [0xff; 6] {
            return self.receive_config & 0x04 != 0;
        }
        if address[0] & 1 == 0 || self.receive_config & 0x08 == 0 {
            return false;
        }
        let hash = (ethernet_crc(address.iter().copied()).reverse_bits() >> 26) as usize;
        self.multicast[hash / 8] & (1 << (hash % 8)) != 0
    }
}

fn ethernet_crc(bytes: impl Iterator<Item = u8>) -> u32 {
    bytes.fold(u32::MAX, |mut crc, byte| {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & 0u32.wrapping_sub(crc & 1));
        }
        crc
    })
}

fn set_low(word: &mut u16, value: u8) {
    *word = (*word & 0xff00) | u16::from(value);
}

fn set_high(word: &mut u16, value: u8) {
    *word = (*word & 0x00ff) | u16::from(value) << 8;
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAC: [u8; 6] = [2, 0x11, 0x22, 0x33, 0x44, 0x55];

    fn dma(nic: &mut Ne2000, mode: u8, address: u16, count: u16) {
        nic.write8(0, START | DMA_ABORT);
        nic.write8(7, ISR_DMA_DONE);
        let [lo, hi] = address.to_le_bytes();
        nic.write8(8, lo);
        nic.write8(9, hi);
        let [lo, hi] = count.to_le_bytes();
        nic.write8(10, lo);
        nic.write8(11, hi);
        nic.write8(0, START | mode);
    }

    fn ring(nic: &mut Ne2000, boundary: u8, current: u8) {
        nic.write8(0, STOP | DMA_ABORT);
        nic.write8(1, 0x46);
        nic.write8(2, 0x4c);
        nic.write8(3, boundary);
        nic.write8(12, 0x04);
        nic.write8(15, ISR_RX | ISR_OVERFLOW);
        nic.write8(0, STOP | DMA_ABORT | 0x40);
        for (port, byte) in (1..=6).zip(MAC) {
            nic.write8(port, byte);
        }
        nic.write8(7, current);
        nic.write8(0, START | DMA_ABORT);
    }

    #[test]
    fn reset_prom_and_remote_dma_interrupt() {
        let mut nic = Ne2000::new(MAC);
        nic.read8(RESET_PORT);
        assert_eq!(nic.read8(0), STOP | DMA_ABORT);
        assert_eq!(nic.read8(7), ISR_RESET);
        nic.write8(15, ISR_DMA_DONE);
        dma(&mut nic, DMA_READ, 0, 32);
        let prom: Vec<_> = (0..16).map(|_| nic.read16_data()).collect();
        assert_eq!(prom[..6], MAC.map(|byte| u16::from_le_bytes([byte; 2])));
        assert_eq!(prom[14..], [0x5757, 0x5757]);
        assert!(nic.irq_asserted());
        nic.write8(7, ISR_DMA_DONE);
        assert!(!nic.irq_asserted());
    }

    #[test]
    fn transmits_exact_ethernet_bytes_and_completes_the_interrupt() {
        let mut nic = Ne2000::new(MAC);
        let mut frame = [0x42; 61];
        frame[0] = 2;
        dma(&mut nic, DMA_WRITE, RAM_START as u16, frame.len() as u16);
        let mut words = frame.chunks_exact(2);
        for pair in &mut words {
            nic.write16_data(u16::from_le_bytes([pair[0], pair[1]]));
        }
        nic.write16_data(u16::from(words.remainder()[0]));
        nic.write8(4, 0x40);
        nic.write8(5, frame.len() as u8);
        nic.write8(15, ISR_TX);
        assert_eq!(nic.write8(0, START | DMA_ABORT | TRANSMIT).unwrap(), frame);
        assert!(nic.irq_asserted());
        assert_eq!(nic.read8(4), 1);
        assert_eq!(nic.read8(0) & TRANSMIT, 0);
        nic.write8(7, ISR_TX);
        assert!(!nic.irq_asserted());
    }

    #[test]
    fn receives_and_remote_dma_wraps_the_configured_ring() {
        let mut nic = Ne2000::new(MAC);
        ring(&mut nic, 0x4a, 0x4b);
        let mut frame = [0x11; 300];
        frame[..6].copy_from_slice(&MAC);
        frame[250..].fill(0x33);
        assert!(nic.receive(&frame));
        assert!(nic.irq_asserted());
        dma(&mut nic, DMA_READ, 0x4b00, 308);
        let data: Vec<_> = (0..308).map(|_| nic.read8(DATA_PORT)).collect();
        assert_eq!(&data[..4], &[1, 0x47, 0x30, 0x01]);
        assert_eq!(data[4..304], frame);
        assert_eq!(
            &data[304..],
            &(!ethernet_crc(frame.into_iter())).to_le_bytes()
        );
        nic.write8(7, ISR_RX);
        assert!(!nic.irq_asserted());
    }

    #[test]
    fn rejects_foreign_unicast_and_reports_ring_overflow() {
        let mut nic = Ne2000::new(MAC);
        ring(&mut nic, 0x46, 0x4b);
        assert!(!nic.receive(&[0x12; 60]));
        assert!(!nic.irq_asserted());
        assert!(!nic.receive(&[0xff; 60]));
        assert_eq!(nic.read8(7), ISR_OVERFLOW);
        assert!(nic.irq_asserted());
    }
}
