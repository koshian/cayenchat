# SPDX-License-Identifier: MPL-2.0
# frozen_string_literal: true

require "json"
require "socket"
require "tmpdir"
require_relative "cayenchat"

C = CayenChat

def check(value, reason)
  raise reason unless value
end

def wait_for(handle, reason)
  deadline = Process.clock_gettime(Process::CLOCK_MONOTONIC) + 8
  until yield
    raise "Timed out: #{reason}" if Process.clock_gettime(Process::CLOCK_MONOTONIC) > deadline
    C.check(handle, C.cc_poll(handle, 20))
  end
end

def lines(handle)
  Array.new(C.cc_line_count(handle)) { |i| C.cc_line(handle, i, false).force_encoding("UTF-8") }
end

def confirm_join(peer, handle, name)
  peer.write(":me!me@host JOIN #{name}\r\n")
  wait_for(handle, "joined #{name}") do
    (0..).lazy.map { |i| C.cc_conversation(handle, i) }.take_while(&:positive?).any? do |id|
      C.cc_name(handle, id) == name && (C.cc_flags(handle, id) & 4) != 0
    end
  end
end

def read_until(peer, pattern)
  loop do
    raise "No response to #{pattern}" unless IO.select([peer], nil, nil, 5)
    line = peer.gets or raise "Connection closed"
    return line.chomp if pattern.match?(line)
  end
end

def welcome(peer)
  read_until(peer, /^USER /)
  peer.write(":irc CAP * LS :echo-message\r\n")
  read_until(peer, /^CAP REQ .*echo-message/)
  peer.write(":irc CAP * ACK :echo-message\r\n")
  read_until(peer, /^CAP END/)
  peer.write(":irc 001 me :Welcome\r\n:irc 376 me :End\r\n")
  joined = []
  until joined.include?("#one") && joined.include?("#two")
    joined.concat(read_until(peer, /^JOIN /).split[1].split(","))
  end
end

Dir.mktmpdir("cayenchat-") do |root|
  path = File.join(root, "settings.json")
  File.write(path, JSON.generate(version: 15, servers: []))
  20.times do
    C.open(path) do |h|
      check(C.cc_select(h, 123) == -1, "missing conversation accepted")
      check(C.cc_submit(h, "offline", 0) == -1, "offline send accepted")
      C.check(h, C.cc_submit(h, "/help", 0))
      check(C.cc_result(h).include?("/join"), "local help missing")
    end
  end

  TCPServer.open("127.0.0.1", 0) do |server|
    profile = {id: "test", host: "127.0.0.1", port: server.addr[1], use_tls: false,
               encoding: "utf8", display_name: "Test", nickname: "me", username: "me",
               channels: "#one,#two", connect_on_startup: true, ircv3: {confirmed_sending: true}}
    logs = File.join(root, "logs")
    File.write(path, JSON.generate(version: 15, servers: [profile],
                                  conversation_log: {channels: true, directory: logs}))
    peer = nil
    C.open(path) do |h|
      wait_for(h, "connection") { IO.select([server], nil, nil, 0) }
      peer = server.accept
      welcome(peer)
      %w[#one #two].each do |name|
        peer.write(":me!me@host JOIN #{name}\r\n:irc 353 me = #{name} :me bob\r\n:irc 366 me #{name} :End\r\n")
      end
      ids = {}
      wait_for(h, "two channels") do
        2.times do |i|
          id = C.cc_conversation(h, i)
          ids[C.cc_name(h, id)] = id if (C.cc_flags(h, id) & 4) != 0
        end
        ids.key?("#one") && ids.key?("#two")
      end
      one, two = ids.values_at("#one", "#two")
      C.check(h, C.cc_select(h, one))
      wait_for(h, "members") { 2.times.any? { |i| C.cc_member(h, i) == "bob" } }
      peer.write(":bob!b@h PRIVMSG #two :me: こんにちは\e[31m\u202e\r\n")
      wait_for(h, "unread") { (C.cc_flags(h, two) & 1) != 0 }
      check((C.cc_flags(h, two) & 2) != 0, "mention missing")
      C.check(h, C.cc_next_unread(h))
      check(C.cc_selected(h) == two && (C.cc_flags(h, two) & 1).zero?, "unread selection")
      line = lines(h).find { |text| text.include?("こんにちは") }
      check(line && !line.match?(/[\e\u202e]/), "unsafe text or missing Unicode")
      C.check(h, C.cc_submit(h, "hello from Ruby", 0))
      C.check(h, C.cc_select(h, one))
      check(read_until(peer, /^PRIVMSG /) == "PRIVMSG #two :hello from Ruby", "wrong destination")
      peer.write(":me!me@host PRIVMSG #two :hello from Ruby\r\n:bob!b@h PRIVMSG #two :after echo\r\n")
      wait_for(h, "received after switch") { (C.cc_flags(h, two) & 1) != 0 }
      check(!lines(h).include?("hello from Ruby"), "echo on wrong channel")
      C.check(h, C.cc_select(h, two))
      wait_for(h, "after echo") { lines(h).include?("after echo") }
      check(lines(h).count("hello from Ruby") == 1, "duplicate message")
      check(C.cc_submit(h, "/join #literal test-key", one) == -1, "pasted key accepted")
      C.check(h, C.cc_submit(h, "/join #literal", one))
      check(read_until(peer, /^(JOIN #literal|PRIVMSG )/) == "PRIVMSG #one :/join #literal", "paste executed")
      check(C.cc_sensitive(h, "/raw MODE #two t+k test-key"), "raw mode key visible")
      check(!C.cc_sensitive(h, "/mode +ov kate bob"), "ordinary mode hidden")
      keyed = "/mode #two +k test-key"
      check(C.cc_sensitive(h, keyed), "mode key visible")
      check(C.cc_submit(h, keyed, one) == -1, "pasted mode key accepted")
      C.check(h, C.cc_submit(h, keyed, 0))
      read_until(peer, /^MODE #two \+k test-key/)
      check(C.cc_sensitive(h, "/join #locked test-key"), "key visible")
      C.check(h, C.cc_submit(h, "/join #locked test-key", 0))
      read_until(peer, /^JOIN #locked /)
      peer.write(":irc 475 me #locked :Bad channel key\r\n:bob!b@h PRIVMSG #two :after refusal\r\n")
      wait_for(h, "JOIN refusal") { lines(h).include?("after refusal") }
      check(C.cc_selected(h) == two, "refused JOIN moved selection")
      check(C.cc_recall(h, true, "draft") == 1 && C.cc_result(h) == "hello from Ruby", "unsafe history")
      check(C.cc_recall(h, false, "hello from Ruby") == 1 && C.cc_result(h) == "draft", "draft lost")
      C.check(h, C.cc_submit(h, "/join #late test-key", 0))
      check(read_until(peer, /^JOIN /) == "JOIN #late test-key", "wrong keyed JOIN")
      C.check(h, C.cc_select(h, one))
      confirm_join(peer, h, "#late")
      check(C.cc_selected(h) == one, "late JOIN overrode manual selection")

      C.check(h, C.cc_submit(h, "/join #new", 0))
      check(read_until(peer, /^JOIN /) == "JOIN #new", "wrong JOIN")
      check(C.cc_selected(h) == one, "selected before JOIN confirmation")
      confirm_join(peer, h, "#new")
      check(C.cc_name(h, C.cc_selected(h)) == "#new", "confirmed JOIN did not select #new")
      C.check(h, C.cc_submit(h, "/join #keyed test-key", 0))
      check(read_until(peer, /^JOIN /) == "JOIN #keyed test-key", "wrong explicit key")
      confirm_join(peer, h, "#keyed")
      check(C.cc_name(h, C.cc_selected(h)) == "#keyed", "confirmed keyed JOIN did not select #keyed")
      C.check(h, C.cc_submit(h, "/join #two", 0))
      check(read_until(peer, /^JOIN /) == "JOIN #two", "wrong repeated JOIN")
      check(C.cc_selected(h) == two, "already joined channel was not selected immediately")
      peer.write((1..150).map { |i| ":bob!b@h PRIVMSG #two :batch-#{i}\r\n" }.join)
      wait_for(h, "burst") { lines(h).last == "batch-150" }
      expected = (51..150).map { |i| "batch-#{i}" }
      check(lines(h) == expected, "live lines should contain the latest 100 messages")
      check(C.cc_line(h, 100, false).nil?, "line past the end should be NULL")
      C.check(h, C.cc_select(h, one))
      C.check(h, C.cc_select(h, two))
      check(lines(h) == expected, "reselecting changed the visible messages")
      peer.close
      wait_for(h, "retry") { IO.select([server], nil, nil, 0) }
      peer = server.accept
      welcome(peer)
      peer.write(":me!me@host JOIN #two\r\n:bob!b@h PRIVMSG #two :back online\r\n")
      wait_for(h, "rejoined") { lines(h).include?("back online") }
      check(C.cc_selected(h) == two, "reconnect changed conversation identity")
    end
    read_until(peer, /^QUIT/)
    peer.close
    text = Dir.glob(File.join(logs, "**", "*")).select { |f| File.file?(f) }.map { |f| File.binread(f) }.join
    check(text.scan("hello from Ruby").size == 1 && !text.include?("test-key"), "unsafe or duplicate log")
  end
end
puts "Ruby FFI loopback passed"
