# SPDX-License-Identifier: MPL-2.0
# frozen_string_literal: true

require "ffi"

module CayenChat
  extend FFI::Library

  base = File.expand_path("../../target/debug/examples", __dir__)
  ffi_lib ENV.fetch("CAYENCHAT_LIB") { File.join(base, FFI.map_library_name("cayenchat_ffi")) }

  attach_function :cc_open, [:string], :pointer
  attach_function :cc_close, [:pointer], :void
  attach_function :cc_poll, [:pointer, :uint32], :int
  attach_function :cc_result, [:pointer], :string
  attach_function :cc_select, [:pointer, :uint32], :int
  attach_function :cc_next_unread, [:pointer], :int
  attach_function :cc_hold_selection, [:pointer], :void
  attach_function :cc_submit, [:pointer, :string, :uint32], :int
  attach_function :cc_recall, [:pointer, :bool, :string], :int
  attach_function :cc_selected, [:pointer], :uint32
  attach_function :cc_conversation, [:pointer, :size_t], :uint32
  attach_function :cc_name, [:pointer, :uint32], :string
  attach_function :cc_network, [:pointer, :uint32], :string
  attach_function :cc_sensitive, [:pointer, :string], :bool
  attach_function :cc_flags, [:pointer, :uint32], :uint32
  attach_function :cc_member, [:pointer, :size_t], :string
  attach_function :cc_line_count, [:pointer], :size_t
  attach_function :cc_line, [:pointer, :size_t, :bool], :string

  class Error < StandardError; end

  def self.open(path = nil)
    handle = cc_open(path)
    raise Error, "Could not open CayenChat settings" if handle.null?

    begin
      yield handle
    ensure
      cc_close(handle)
    end
  end

  def self.check(handle, code)
    raise Error, cc_result(handle).force_encoding("UTF-8") if code.negative?

    code
  end
end
