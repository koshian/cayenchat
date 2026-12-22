# SPDX-License-Identifier: MPL-2.0
# frozen_string_literal: true

# Exercise the real keyboard and screen without a display or an IRC account.
require "io/console"
require "json"
require "pty"
require "socket"
require "timeout"
require "tmpdir"

def screen_until(tty, text)
  seen = +"".b
  until seen.include?(text.b)
    raise "Missing #{text.inspect} in #{seen.byteslice(-512..).inspect}" unless IO.select([tty], nil, nil, 5)
    seen << tty.readpartial(8192)
    seen = seen.byteslice(-65536, 65536) if seen.bytesize > 65536
  end
  seen
end

Timeout.timeout(25) do
  Dir.mktmpdir("cayenchat-pty-") do |root|
    TCPServer.open("127.0.0.1", 0) do |server|
      settings = File.join(root, "settings.json")
      profile = {id: "test", display_name: "Test", host: "127.0.0.1", port: server.addr[1],
                 use_tls: false, encoding: "utf8", nickname: "me", username: "me",
                 channels: "#room", connect_on_startup: true}
      File.write(settings, JSON.generate(version: 15, servers: [profile],
                                        conversation_log: {channels: false, private: false}))
      PTY.spawn(RbConfig.ruby, File.join(__dir__, "terminal.rb"), settings) do |out, input, pid|
        out.winsize = [24, 90]
        peer = server.accept
        raise "missing USER" unless peer.each_line.any? { |line| line.start_with?("USER ") }
        peer.write(":irc CAP * LS :\r\n:irc 001 me :Welcome\r\n:irc 376 me :End\r\n")
        peer.write(":me!me@host JOIN #room\r\n")
        screen_until(out, "#room")
        input.write("\t")
        screen_until(out, "[Test/#room]")
        input.write("下書き")
        screen_until(out, "> 下書き")
        peer.write(":bob!b@host PRIVMSG #room :incoming while editing\r\n")
        after = screen_until(out, "incoming while editing")
        screen_until(out, "> 下書き") unless after.include?("> 下書き".b)
        input.write("です\r")
        sent = peer.each_line.find { |line| line.start_with?("PRIVMSG ") }
        raise "wrong message" unless sent&.chomp&.b == "PRIVMSG #room 下書きです".b
        input.write("\e[200~/me first\rsecond\e[201~")
        screen_until(out, "> /me first second")
        input.write("\r")
        literal = peer.each_line.find { |line| line.start_with?("PRIVMSG ") }
        raise "unexpected paste: #{literal.inspect}" unless literal&.chomp == "PRIVMSG #room :/me first second"
        input.write("\e[200~" + "a" * 8193 + "\e[201~\r")
        screen_until(out, "Input exceeds 8192 bytes")
        input.write("\u0015ok\r")
        next_line = peer.each_line.find { |line| line.start_with?("PRIVMSG ") }
        raise "truncated paste sent" unless next_line&.chomp == "PRIVMSG #room ok"
        peer.write(":irc 417 me :Do not repeat this reason\r\n")
        feedback = screen_until(out, "The server reported a command error.")
        raise "server text in status" if feedback.include?("Do not repeat this reason")
        # A JOIN confirmed during editing leaves the draft where it began.
        peer.write(":NickServ!s@host PRIVMSG me :identify now\r\n")
        screen_until(out, "Test/NickServ")
        input.write("\t")
        screen_until(out, "[Test/NickServ")
        join = lambda do |channel|
          input.write("/join #{channel}\r")
          raise "missing JOIN" unless peer.each_line.find { |line| line.start_with?("JOIN #{channel}") }
          # Wait until the terminal has drawn past the command and is idle.
          peer.write(":NickServ!s@host PRIVMSG me :sent #{channel}\r\n")
          screen_until(out, "sent #{channel}")
        end
        confirm = lambda do |channel|
          peer.write(":me!me@host JOIN #{channel}\r\n")
          screen_until(out, "Test/#{channel}")
        end
        # The confirmation follows the first keys at once, while the terminal
        # may still be waiting for the network.
        join.call("#public")
        input.write("IDENTIFY dummy-example")
        sleep 0.005
        joined = confirm.call("#public")
        joined << screen_until(out, "> [hidden]") unless joined.include?("> [hidden]".b)
        raise "secret shown" if joined.include?("dummy-example".b)
        input.write("\r")
        secret = peer.each_line.find { |line| line.start_with?("PRIVMSG ") }
        raise "draft moved: #{secret.inspect}" unless secret&.chomp == "PRIVMSG NickServ :IDENTIFY dummy-example"
        input.write("\u0010")
        screen_until(out, "> /join #public")
        input.write("\u0015")
        # A paste has started but its text has not arrived yet.
        join.call("#pasted")
        input.write("\e[200~")
        screen_until(out, "Paste: Enter sends")
        confirm.call("#pasted")
        input.write("IDENTIFY dummy-example\e[201~")
        pasted = screen_until(out, "> [hidden]")
        raise "pasted secret shown" if pasted.include?("dummy-example".b)
        input.write("\r")
        screen_until(out, "Refusing to paste")
        input.write("\u0015\u0010")
        screen_until(out, "> /join #pasted")
        input.write("\u0015")
        # End the first input burst exactly on Enter, with another draft
        # already queued for NickServ before the JOIN can be confirmed.
        peer.write(":NickServ!s@host PRIVMSG me :ready for burst\r\n")
        screen_until(out, "ready for burst")
        command = "/join #burst ".ljust(127, "a")
        input.write("#{command}\rIDENTIFY dummy-example\r")
        raise "missing burst JOIN" unless peer.each_line.any? { |line| line.start_with?("JOIN #burst ") }
        burst = confirm.call("#burst")
        raise "burst secret shown" if burst.include?("dummy-example".b)
        sent = peer.each_line.find { |line| line.start_with?("PRIVMSG ") }
        raise "burst draft moved" unless sent&.chomp == "PRIVMSG NickServ :IDENTIFY dummy-example"
        input.write("\u0010")
        screen_until(out, "> /join #pasted")
        input.write("\u0004")
        raise "missing QUIT" unless peer.each_line.any? { |line| line.start_with?("QUIT") }
        _, status = Process.wait2(pid)
        raise "terminal exited with #{status}" unless status.success?
      ensure
        peer&.close
      end
    end
  end
end
puts "Terminal editing passed"
