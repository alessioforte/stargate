//! A local SMTP server for tests that read the emails a child process sends.
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    sync::mpsc,
};

/// Accept every email on `listener` and send each message, headers included,
/// before acknowledging it: a sender that has finished left nothing in flight.
pub(super) async fn receive(listener: TcpListener, messages: mpsc::Sender<String>) {
    loop {
        let (mut socket, _) = listener.accept().await.unwrap();
        let (reader, mut writer) = socket.split();
        let mut lines = BufReader::new(reader).lines();
        writer.write_all(b"220 localhost\r\n").await.unwrap();
        while let Some(line) = lines.next_line().await.unwrap() {
            if line == "QUIT" {
                writer.write_all(b"221 bye\r\n").await.unwrap();
                break;
            }
            if line == "DATA" {
                writer.write_all(b"354 send message\r\n").await.unwrap();
                let mut message = String::new();
                while let Some(line) = lines.next_line().await.unwrap()
                    && line != "."
                {
                    message.push_str(&line);
                    message.push('\n');
                }
                messages.send(message).await.unwrap();
            }
            writer.write_all(b"250 OK\r\n").await.unwrap();
        }
    }
}
