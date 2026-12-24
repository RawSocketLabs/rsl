//! End-to-end resolver tests over real loopback sockets: fake server threads receive the
//! query and reply, exercising the full `Resolver` UDP and TCP paths — no external network.
#![cfg(feature = "client")]

mod e2e {
    use dns::{Header, Message, QClass, QType, Question, RData, Record, Resolver, State};
    use std::io::{Read, Write};
    use std::net::{Ipv4Addr, TcpListener, UdpSocket};
    use std::time::Duration;

    // ID 0x4e21, recursion disabled, one AAAA question for Lab.example.
    const QUERY: &[u8] = b"\x4e\x21\0\0\0\x01\0\0\0\0\0\0\x03Lab\x07example\0\0\x1c\0\x01";
    const TIMEOUT: Duration = Duration::from_secs(5);

    #[test]
    fn exchange_udp_retries_the_same_message_after_a_wrong_id() {
        let query = Message::decode_exact(QUERY).unwrap();
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket.set_read_timeout(Some(TIMEOUT)).unwrap();
        let resolver = Resolver::new(socket.local_addr().unwrap()).with_retries(1);
        let server = std::thread::spawn(move || {
            let mut buf = [0; 512];
            for id in [0x20, 0x21] {
                let (n, peer) = socket.recv_from(&mut buf).unwrap();
                assert_eq!(&buf[..n], QUERY);
                buf[1] = id;
                buf[2] = 0x80;
                socket.send_to(&buf[..n], peer).unwrap();
            }
        });
        let reply = resolver.exchange_udp(&query).unwrap();
        assert_eq!(reply.header.id, 0x4e21);
        server.join().unwrap();
    }

    #[test]
    fn exchange_tcp_frames_the_supplied_message_and_checks_the_reply() {
        let query = Message::decode_exact(QUERY).unwrap();
        for wrong_question in [false, true] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let resolver = Resolver::new(listener.local_addr().unwrap());
            let server = std::thread::spawn(move || {
                let (mut conn, _) = listener.accept().unwrap();
                conn.set_read_timeout(Some(TIMEOUT)).unwrap();
                conn.set_write_timeout(Some(TIMEOUT)).unwrap();
                let mut frame = [0; QUERY.len() + 2];
                conn.read_exact(&mut frame).unwrap();
                assert_eq!(
                    &frame[..2],
                    &u16::try_from(QUERY.len()).unwrap().to_be_bytes()
                );
                let payload = &mut frame[2..];
                assert_eq!(payload, QUERY);
                payload[2] = 0x80;
                if wrong_question {
                    // Change QTYPE from AAAA to A while preserving ID and name.
                    payload[QUERY.len() - 3] = 1;
                }
                conn.write_all(&frame).unwrap();
            });
            let reply = resolver.exchange_tcp(&query);
            if wrong_question {
                assert!(matches!(reply, Err(dns::ResolveError::Mismatch)));
            } else {
                assert_eq!(reply.unwrap().header.id, 0x4e21);
            }
            server.join().unwrap();
        }
    }

    #[test]
    fn exchange_tcp_rejects_oversized_messages_before_connecting() {
        let mut query = Message::decode_exact(QUERY).unwrap();
        query.questions = vec![query.questions[0].clone(); 14_000];
        query.header.qdcount = bnb::WireLen::auto();
        assert!(query.to_bytes().unwrap().len() > usize::from(u16::MAX));
        let resolver = Resolver::new("127.0.0.1:0".parse().unwrap());
        assert!(matches!(
            resolver.exchange_tcp(&query),
            Err(dns::ResolveError::QueryTooLong(_))
        ));
    }

    /// A response `Message` echoing `id` with one A record for `example.com`, optionally
    /// with the TC (truncated) bit set.
    fn a_response(id: u16, ip: Ipv4Addr, truncated: bool) -> Message {
        let answer = Record::builder_for("example.com", RData::A(ip))
            .ttl(60)
            .build()
            .unwrap();
        let header = Header::builder()
            .id(id)
            .state(State::new().with_response(true).with_truncated(truncated))
            .build()
            .unwrap();
        Message::builder()
            .header(header)
            .questions(vec![
                Question::builder()
                    .name_str("example.com")
                    .unwrap()
                    .qtype(QType::A)
                    .qclass(QClass::Internet)
                    .build()
                    .unwrap(),
            ])
            .answers(vec![answer])
            .build()
            .unwrap()
    }

    #[test]
    fn resolver_resolves_over_loopback_udp() {
        // A minimal "server": bind a UDP socket, and in a thread answer one query, echoing its
        // id and returning a single A record.
        let server = UdpSocket::bind("127.0.0.1:0").unwrap();
        let server_addr = server.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let mut buf = [0u8; 512];
            let (n, from) = server.recv_from(&mut buf).unwrap();
            let query = Message::decode_exact(&buf[..n]).unwrap();
            assert_eq!(query.questions[0].name.to_string(), "example.com");

            let answer =
                Record::builder_for("example.com", RData::A(Ipv4Addr::new(93, 184, 216, 34)))
                    .ttl(60)
                    .build()
                    .unwrap();
            let header = Header::builder()
                .id(query.header.id)
                .state(State::new().with_response(true))
                .build()
                .unwrap();
            let resp = Message::builder()
                .header(header)
                .questions(vec![
                    Question::builder()
                        .name_str("example.com")
                        .unwrap()
                        .qtype(QType::A)
                        .qclass(QClass::Internet)
                        .build()
                        .unwrap(),
                ])
                .answers(vec![answer])
                .build()
                .unwrap();
            server.send_to(&resp.to_bytes().unwrap(), from).unwrap();
        });

        let resolver = Resolver::new(server_addr);
        let ips = resolver.resolve_ipv4("example.com").unwrap();
        assert_eq!(ips, vec![Ipv4Addr::new(93, 184, 216, 34)]);

        handle.join().unwrap();
    }

    #[test]
    fn tcp_matches_the_question_when_present() {
        for response_question in [Some(QType::A), Some(QType::AAAA), None] {
            let result = query_tcp_with_response_question(response_question);
            if response_question == Some(QType::AAAA) {
                assert!(matches!(result, Err(dns::ResolveError::Mismatch)));
            } else {
                assert_eq!(
                    result.unwrap().answers[0].data,
                    RData::A(Ipv4Addr::new(10, 0, 0, 1))
                );
            }
        }
    }

    fn query_tcp_with_response_question(
        response_question: Option<QType>,
    ) -> Result<Message, dns::ResolveError> {
        // A fake DNS-over-TCP server: accept one connection, read the 2-byte length prefix +
        // query, and reply with a length-prefixed response echoing the query id.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let server_addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut len_buf = [0u8; 2];
            conn.read_exact(&mut len_buf).unwrap();
            let n = usize::from(u16::from_be_bytes(len_buf));
            let mut query_buf = vec![0u8; n];
            conn.read_exact(&mut query_buf).unwrap();
            let query = Message::decode_exact(&query_buf).unwrap();

            let mut resp = a_response(query.header.id, Ipv4Addr::new(10, 0, 0, 1), false);
            if let Some(qtype) = response_question {
                resp.questions[0].qtype = qtype;
            } else {
                resp.questions.clear();
            }
            let resp = resp.to_bytes().unwrap();
            conn.write_all(&u16::try_from(resp.len()).unwrap().to_be_bytes())
                .unwrap();
            conn.write_all(&resp).unwrap();
        });

        let resolver = Resolver::new(server_addr);
        let result = resolver.query_tcp("example.com", QType::A);
        handle.join().unwrap();
        result
    }

    #[test]
    fn query_falls_back_to_tcp_on_a_truncated_udp_response() {
        // A UDP socket and a TCP listener on the *same* port: the UDP side replies with the TC
        // bit set, so `query` must fall back to TCP, which serves the full answer.
        let udp = UdpSocket::bind("127.0.0.1:0").unwrap();
        let addr = udp.local_addr().unwrap();
        let tcp = TcpListener::bind(addr).unwrap();

        let udp_thread = std::thread::spawn(move || {
            let mut buf = [0u8; 512];
            let (n, from) = udp.recv_from(&mut buf).unwrap();
            let query = Message::decode_exact(&buf[..n]).unwrap();
            // Truncated (TC) response — forces the TCP fallback.
            let resp = a_response(query.header.id, Ipv4Addr::LOCALHOST, true)
                .to_bytes()
                .unwrap();
            udp.send_to(&resp, from).unwrap();
        });
        let tcp_thread = std::thread::spawn(move || {
            let (mut conn, _) = tcp.accept().unwrap();
            let mut len_buf = [0u8; 2];
            conn.read_exact(&mut len_buf).unwrap();
            let mut query_buf = vec![0u8; usize::from(u16::from_be_bytes(len_buf))];
            conn.read_exact(&mut query_buf).unwrap();
            let query = Message::decode_exact(&query_buf).unwrap();
            // The full (untruncated) answer over TCP.
            let resp = a_response(query.header.id, Ipv4Addr::new(8, 8, 8, 8), false)
                .to_bytes()
                .unwrap();
            conn.write_all(&u16::try_from(resp.len()).unwrap().to_be_bytes())
                .unwrap();
            conn.write_all(&resp).unwrap();
        });

        let ips = Resolver::new(addr).resolve_ipv4("example.com").unwrap();
        assert_eq!(ips, vec![Ipv4Addr::new(8, 8, 8, 8)]); // came from the TCP fallback

        udp_thread.join().unwrap();
        tcp_thread.join().unwrap();
    }
}
