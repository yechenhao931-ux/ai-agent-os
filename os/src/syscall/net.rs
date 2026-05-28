use crate::drivers::NET_DEVICE;
use crate::net::port_table::{PortFd, accept, listen, port_acceptable};
use crate::net::socket::{add_socket, is_synacked, remove_socket};
use crate::net::tcp::TCP;
use crate::net::udp::UDP;
use crate::net::{IPv4, LOSE_NET_STACK, net_interrupt_handler};
use crate::task::{current_process, current_task, current_trap_cx};
use alloc::sync::Arc;
use lose_net_stack::{MacAddress, TcpFlags, packets::tcp::TCPPacket};

// just support udp
pub fn sys_connect(raddr: u32, lport: u16, rport: u16) -> isize {
    let process = current_process();
    let mut inner = process.inner_exclusive_access();
    let fd = inner.alloc_fd();
    let udp_node = UDP::new(IPv4::from_u32(raddr), lport, rport);
    inner.fd_table[fd] = Some(Arc::new(udp_node));
    fd as isize
}

// outbound TCP connect: SYN -> wait SYN-ACK -> ACK, then expose a TCP fd.
pub fn sys_connect_tcp(raddr: u32, lport: u16, rport: u16) -> isize {
    let target = IPv4::from_u32(raddr);

    // Register the socket *before* sending SYN so the interrupt handler can
    // match the incoming SYN-ACK back to this connection.
    let socket_index = match add_socket(target, lport, rport) {
        Some(i) => i,
        None => return -1,
    };

    // Build & transmit the SYN.
    let syn_bytes = {
        let stack = LOSE_NET_STACK.0.exclusive_access();
        let syn = TCPPacket {
            source_ip: stack.ip,
            source_mac: stack.mac,
            source_port: lport,
            dest_ip: target,
            dest_mac: MacAddress::new([0xff, 0xff, 0xff, 0xff, 0xff, 0xff]),
            dest_port: rport,
            data_len: 0,
            seq: 0,
            ack: 0,
            flags: TcpFlags::S,
            win: 65535,
            urg: 0,
            data: &[],
        };
        syn.build_data()
    };
    NET_DEVICE.transmit(&syn_bytes);

    // Synchronously consume packets until we see the SYN-ACK. NOTE: each
    // call to net_interrupt_handler() invokes VirtIONet::recv() which
    // posts ONE rx buffer and then spin-blocks until that buffer is filled.
    // There is no non-blocking poll in this driver, so if the peer is
    // unreachable this hangs (same behaviour as accept()).
    const MAX_SPINS: usize = 5_000_00;
    let mut spins = 0;

    while !is_synacked(socket_index) {
        net_interrupt_handler();
        spins += 1;
        if spins > MAX_SPINS {
            remove_socket(socket_index);
            return -2;
        }
    }

    // Hand the established connection to the user as a normal fd. The socket
    // table entry already exists; wrap it with a TCP struct that points to
    // the same index, so Drop still cleans up correctly.
    let process = current_process();
    let mut inner = process.inner_exclusive_access();
    let fd = inner.alloc_fd();
    let tcp = TCP::from_existing(target, lport, rport, socket_index);
    inner.fd_table[fd] = Some(Arc::new(tcp));
    fd as isize
}

// listen a port
pub fn sys_listen(port: u16) -> isize {
    match listen(port) {
        Some(port_index) => {
            let process = current_process();
            let mut inner = process.inner_exclusive_access();
            let fd = inner.alloc_fd();
            let port_fd = PortFd::new(port_index);
            inner.fd_table[fd] = Some(Arc::new(port_fd));

            // NOTICE: this return the port index, not the fd
            port_index as isize
        }
        None => -1,
    }
}

// accept a tcp connection
pub fn sys_accept(port_index: usize) -> isize {
    println!("accepting port {}", port_index);

    let task = current_task().unwrap();
    accept(port_index, task);
    // block_current_and_run_next();

    // NOTICE: There does not have interrupt handler, just call it munually.
    loop {
        net_interrupt_handler();

        if !port_acceptable(port_index) {
            break;
        }
    }

    let cx = current_trap_cx();
    cx.x[10] as isize
}
