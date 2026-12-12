import net from "node:net";

// A local sink accepts messages without keeping addresses, link tokens or bodies.
export async function startSmtp() {
  let messages = 0;
  const sockets = new Set();
  const server = net.createServer((socket) => {
    sockets.add(socket);
    socket.on("close", () => sockets.delete(socket));
    socket.on("error", () => socket.destroy());
    socket.setEncoding("utf8");
    socket.write("220 localhost ESMTP\r\n");
    let buffer = "";
    let data = false;
    socket.on("data", (chunk) => {
      buffer += chunk;
      let end;
      while ((end = buffer.indexOf("\r\n")) !== -1) {
        const line = buffer.slice(0, end);
        buffer = buffer.slice(end + 2);
        if (data) {
          if (line === ".") {
            data = false;
            messages++;
            socket.write("250 Accepted\r\n");
          }
        } else if (/^DATA$/i.test(line)) {
          data = true;
          socket.write("354 End with a dot\r\n");
        } else if (/^QUIT$/i.test(line)) {
          socket.end("221 Bye\r\n");
        } else if (/^(EHLO|HELO) /i.test(line)) {
          socket.write("250 localhost\r\n");
        } else {
          socket.write("250 OK\r\n");
        }
      }
    });
  });
  await new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(0, "127.0.0.1", resolve);
  });
  return {
    port: server.address().port,
    messages: () => messages,
    close: () =>
      new Promise((resolve) => {
        for (const socket of sockets) socket.destroy();
        server.close(resolve);
      }),
  };
}
