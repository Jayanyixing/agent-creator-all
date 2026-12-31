# AC SU MCP Bridge (Windows coexistence loader for agent-creator-win)
# Installed under ac_su_mcp.rb + ac_su_mcp/ on port 9879 so it coexists cleanly
# with SketchUp MCP Pro (9876) and Znzmo su_mcp (9877) without overwriting either.
require 'sketchup.rb'
require 'extensions.rb'

module KhuongDoan
  module SuMcp
    PLUGIN_ID = 'ac_su_mcp'.freeze unless const_defined?(:PLUGIN_ID, false)

    unless file_loaded?(__FILE__)
      ext = SketchupExtension.new('AC SU MCP Bridge', File.join(File.dirname(__FILE__), PLUGIN_ID, 'main'))
      ext.description = 'agent-creator-win SketchUp MCP bridge (127.0.0.1:9879, coexists with 9876/9877).'
      ext.version     = '1.10.1'
      ext.creator     = 'Khuong Doan / agent-creator-win'
      Sketchup.register_extension(ext, true)
      file_loaded(__FILE__)
    end
  end
end
