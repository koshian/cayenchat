# SPDX-License-Identifier: MPL-2.0
# frozen_string_literal: true

require "io/console"
require_relative "cayenchat"

# Only terminal state lives here. Rust owns the conversation and input history.
class Terminal
  C = CayenChat

  def initialize(handle)
    @h = handle
    @draft = +""
    @note = ""
    @escape = nil
    @pasting = false
  end

  def run
    STDIN.raw do
      print "\e[?1049h\e[?7l\e[?2004h"
      draw
      status = 0
      loop do
        # Wait on the keyboard and read it before polling, so a key typed on
        # this screen is handled before a confirmed JOIN can move it.
        input = IO.select([STDIN], nil, nil, status.positive? ? 0 : 0.04)
        changed = false
        # Drain a burst of input without delaying the next network poll.
        128.times do
          break unless input
          char = STDIN.getc
          return if !char || ["\u0003", "\u0004"].include?(char)
          changed = key(char.scrub) || changed
          input = IO.select([STDIN], nil, nil, 0)
        end
        # Enter at the burst limit may have just reserved a JOIN. The next
        # key is already here and belongs to the same screen.
        C.cc_hold_selection(@h) if input
        status = C.check(@h, C.cc_poll(@h, 0))
        @note = C.cc_result(@h) if status == 2 && !@overflow
        changed ||= status.positive?
        draw if changed || @size != STDOUT.winsize
      end
    ensure
      print "\e[?2004l\e[?7h\e[?1049l"
    end
  end

  private

  def ids
    (0...).lazy.map { |i| C.cc_conversation(@h, i) }.take_while(&:positive?).to_a
  end

  def key(char)
    # Someone at the keyboard keeps their conversation: any key gives up a
    # pending JOIN's move, so a draft or paste never changes destination.
    # Enter on /join reserves afresh when it submits below.
    C.cc_hold_selection(@h)
    if char == "\e"
      @escape = +""
      return false
    end
    if @escape
      @escape << char
      return false if @escape.match?(/\A\[[0-9;]{0,10}\z/)
      sequence, @escape = @escape, nil
      case sequence
      when "[200~"
        @note = "" unless @overflow
        @pasting = true
        @paste_to ||= C.cc_selected(@h)
      when "[201~" then @pasting = false
      when "[A", "[B" then recall(sequence == "[A") unless @pasting
      end
      return true
    end
    if @pasting
      # A paste never presses Enter or runs a navigation shortcut.
      append(char.match?(/[[:cntrl:]]/) ? " " : char)
      return false
    end
    return true if @overflow && char != "\u0015"
    case char
    when "\r", "\n"
      unless @draft.empty?
        raise C::Error, "Select a conversation before pasting. Clear with ^U." if @paste_to == 0
        C.check(@h, C.cc_submit(@h, @draft, @paste_to || 0))
        @note = C.cc_result(@h)
        @draft.clear
      end
    when "\u007f", "\b" then @draft.chop!
    when "\u0015"
      @overflow = false
      @draft.clear
      @note = ""
    when "\u0010", "\u000e" then recall(char == "\u0010")
    when "\t", "\u0007"
      if !@draft.empty?
        @note = "Send or clear this draft before switching."
      elsif char == "\u0007"
        C.check(@h, C.cc_next_unread(@h))
      else
        rows = ids
        index = rows.index(C.cc_selected(@h)) || -1
        C.check(@h, C.cc_select(@h, rows[(index + 1) % rows.size])) unless rows.empty?
      end
    else
      append(char) unless char.match?(/[[:cntrl:]]/)
    end
    @paste_to = nil if @draft.empty?
    true
  rescue C::Error => e
    @note = e.message
    true
  end

  def append(char)
    if @draft.bytesize + char.bytesize > 8192
      @overflow = true
      @note = "Input exceeds 8192 bytes. Nothing sent. Clear with ^U."
    elsif !@overflow
      @draft << char
    end
  end

  def recall(older)
    return if @paste_to
    if C.check(@h, C.cc_recall(@h, older, @draft)).positive?
      @draft = C.cc_result(@h).force_encoding("UTF-8")
    end
  end

  # Apply a final single-line gate to server text, local input and errors.
  def clean(text)
    text.dup.force_encoding("UTF-8").scrub.gsub(/[[:cntrl:]\u061c\u200e\u200f\u2028-\u202e\u2066-\u2069]/, " ")
  end

  def draw
    @size = STDOUT.winsize
    height, width = @size.map { |n| [n, 8].max }
    selected = C.cc_selected(@h)
    rows = ids
    tabs = rows.rotate(rows.index(selected) || 0).first(16).map do |id|
      flags = C.cc_flags(@h, id)
      mark = (flags & 2) != 0 ? "!" : ((flags & 1) != 0 ? "*" : "")
      title = "#{clean(C.cc_network(@h, id))}/#{clean(C.cc_name(@h, id))}#{mark}"
      title += " (inactive)" if (flags & 4).zero?
      selected == id ? "[#{title}]" : title
    end
    members = 32.times.lazy.map { |i| C.cc_member(@h, i) }.take_while(&:itself).map { |n| clean(n) }
    screen = [tabs.empty? ? "No conversations yet" : tabs.join("  "), "Members  #{members.to_a.join(" ")}"]
    count = C.cc_line_count(@h)
    [count - height + 5, 0].max.upto(count - 1) do |index|
      sender = clean(C.cc_line(@h, index, true))
      body = clean(C.cc_line(@h, index, false))
      screen << (sender.empty? ? body : "<#{sender}> #{body}")
    end
    screen << "" while screen.size < height - 3
    screen << "Tab switch  ^G unread  ↑↓ history  ^U clear  ^D quit"
    screen << clean(@paste_to && @note.empty? ? "Paste: Enter sends literal text. ^U cancels." : @note)
    draft = C.cc_sensitive(@h, @draft) ? "[hidden]" : clean(@draft)
    screen << "> #{draft.chars.last((width - 3) / 2).join}"
    print "\e[H", screen.map { |line| "\e[2K#{line}" }.join("\r\n")
  end
end

if $PROGRAM_NAME == __FILE__
  abort "Usage: ruby terminal.rb [settings.json]" unless ARGV.length <= 1 && STDIN.tty? && STDOUT.tty?
  STDOUT.sync = true
  STDIN.set_encoding("UTF-8")
  begin
    CayenChat.open(ARGV.first) { |handle| Terminal.new(handle).run }
  rescue CayenChat::Error => e
    abort e.message
  end
end
