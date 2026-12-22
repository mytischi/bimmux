# bimmux Live Bridge — Zero-dependency SketchUp Ruby Daemon (TCP 127.0.0.1 JSON-RPC)
# Dispatches all SketchUp API calls safely on the UI main thread via UI.start_timer.

require 'sketchup.rb'
require 'socket'
require 'json'
require 'fileutils'
require 'stringio'
require 'time'
require 'securerandom'

module BimmuxBridge
  BIMMUX_VERSION = '0.8.6'
  INCH_TO_MM = 25.4
  MM_TO_INCH = 1.0 / 25.4

  class << self
    attr_reader :port, :discovery_file

    def start
      return if @running

      @running = true
      @auth_token = SecureRandom.hex(24)
      @server = TCPServer.new('127.0.0.1', 0)
      @port = @server.addr[1]
      @cached_model_title = ''
      @cached_model_path = ''
      refresh_model_cache
      write_discovery_file

      # Pure UI-thread non-blocking poll (Ruby Thread.new starves when SketchUp is idle on Windows)
      @timer_id = UI.start_timer(0.05, true) { poll_server }

      @observer = QuitObserver.new
      Sketchup.add_observer(@observer)
      at_exit { stop }
    end

    def stop
      return unless @running

      @running = false
      begin
        UI.stop_timer(@timer_id) if @timer_id
      rescue => _e
      end
      begin
        @server.close if @server && !@server.closed?
      rescue => _e
      end
      begin
        File.delete(@discovery_file) if @discovery_file && File.exist?(@discovery_file)
      rescue => _e
      end
    end

    def refresh_model_cache
      model = Sketchup.active_model
      @cached_model_title = model ? (model.title.empty? ? 'Untitled' : model.title) : ''
      @cached_model_path = model ? model.path.to_s : ''
    rescue => _e
    end

    def write_discovery_file
      @auth_token ||= SecureRandom.hex(24)
      local = ENV['LOCALAPPDATA'] || Dir.tmpdir
      dir = File.join(local, 'bimmux', 'sketchup')
      FileUtils.mkdir_p(dir)
      @discovery_file = File.join(dir, "#{Process.pid}.json")
      meta = {
        schema_version: '0.1',
        pid: Process.pid,
        port: @port,
        token: @auth_token,
        sketchup_version: Sketchup.version,
        active_model: @cached_model_title,
        model_path: @cached_model_path,
        started_at: Time.now.utc.iso8601
      }
      File.write(@discovery_file, JSON.generate(meta), mode: 'wb')
      begin
        File.chmod(0o600, @discovery_file)
      rescue => _chmod_err
      end
    rescue => _e
    end

    private

    def poll_server
      return unless @running && @server && !@server.closed?

      8.times do
        client = @server.accept_nonblock(exception: false)
        break if client == :wait_readable || client.nil?

        handle_client(client)
      end
    rescue IOError, Errno::EBADF
      stop
    rescue => _e
    end

    def handle_client(sock)
      ready = IO.select([sock], nil, nil, 0.5)
      return unless ready

      line = sock.gets("\n")
      return if line.nil? || line.strip.empty?

      req = JSON.parse(line)
      resp = dispatch_on_main_thread(req)
      sock.write("#{JSON.generate(resp)}\n")
      sock.flush
    rescue => e
      err = {
        id: '0',
        ok: false,
        error: { code: 'BRIDGE_PROTOCOL_ERROR', message: e.message }
      }
      begin
        sock.write("#{JSON.generate(err)}\n")
        sock.flush
      rescue => _ignore
      end
    ensure
      begin
        sock.close
      rescue => _ignore
      end
    end

    def valid_token?(candidate)
      return false unless candidate.is_a?(String) && @auth_token.is_a?(String) && !@auth_token.empty?

      a = candidate.b
      b = @auth_token.b
      return false unless a.bytesize == b.bytesize

      diff = 0
      a.bytesize.times { |i| diff |= a.getbyte(i) ^ b.getbyte(i) }
      diff == 0
    end

    def dispatch_on_main_thread(req)
      t0 = Process.clock_gettime(Process::CLOCK_MONOTONIC)
      req_id = '0'
      raise 'Request must be a JSON object.' unless req.is_a?(Hash)

      req_id = (req['id'] || '0').to_s
      method = (req['method'] || '').to_s
      params = req['params'].is_a?(Hash) ? req['params'] : {}

      unless valid_token?(req['token'])
        ms = ((Process.clock_gettime(Process::CLOCK_MONOTONIC) - t0) * 1000.0).round(2)
        return {
          id: req_id,
          ok: false,
          error: {
            code: 'UNAUTHORIZED',
            message: 'Invalid or missing bridge auth token.'
          },
          latency_ms: ms
        }
      end

      result =
        case method
        when 'ping'
          handle_ping
        when 'open_file'
          handle_open_file(params)
        when 'pull'
          handle_pull(params)
        when 'push'
          handle_push(params)
        when 'capture'
          handle_capture(params)
        when 'exec'
          handle_exec(params)
        else
          raise "Unknown RPC method: #{method}"
        end

      refresh_model_cache
      ms = ((Process.clock_gettime(Process::CLOCK_MONOTONIC) - t0) * 1000.0).round(2)
      { id: req_id, ok: true, result: result, latency_ms: ms }
    rescue => e
      ms = ((Process.clock_gettime(Process::CLOCK_MONOTONIC) - t0) * 1000.0).round(2)
      {
        id: req_id,
        ok: false,
        error: {
          code: 'SKETCHUP_RUBY_ERROR',
          message: "#{e.class}: #{e.message}",
          backtrace: (e.backtrace || []).first(5)
        },
        latency_ms: ms
      }
    end

    def handle_ping
      refresh_model_cache
      {
        pid: Process.pid,
        port: @port,
        sketchup_version: Sketchup.version,
        active_model: @cached_model_title,
        model_path: @cached_model_path
      }
    end

    def handle_open_file(params)
      path = params['path'].to_s
      raise 'path is required' if path.empty? || !File.exist?(path)

      ok = Sketchup.open_file(path, with_status: false)
      refresh_model_cache
      write_discovery_file
      { opened: !!ok, path: path, active_model: @cached_model_title }
    end

    def sanitize_key(raw)
      s = raw.to_s.strip.gsub(/[^A-Za-z0-9._:\/-]+/, '_').gsub(/_+/, '_').gsub(/\A[_\/]+|[_\/]+\z/, '')
      s.empty? ? 'skp/el' : s[0, 180]
    end

    def infer_category(tag, name)
      hay = "#{tag} #{name}".downcase
      return 'OST_Walls' if hay =~ /wall|стен/
      return 'OST_Floors' if hay =~ /floor|slab|перекрыт|плит/
      return 'OST_Roofs' if hay =~ /roof|кровл|крыш/
      return 'OST_Ceilings' if hay =~ /ceiling|потолок/
      return 'OST_Columns' if hay =~ /column|колонн/
      return 'OST_StructuralFraming' if hay =~ /beam|framing|балк|ригел/
      return 'OST_Doors' if hay =~ /door|двер/
      return 'OST_Windows' if hay =~ /window|окн|curtain|витраж/
      return 'OST_Furniture' if hay =~ /furniture|мебел/
      return 'OST_Toposolid' if hay =~ /topo|site|terrain|рельеф/
      'OST_GenericModel'
    end

    def tag_name_of(entity)
      layer = entity.respond_to?(:layer) ? entity.layer : nil
      return 'Untagged' unless layer

      nm = layer.respond_to?(:display_name) ? layer.display_name : layer.name
      (nm.nil? || nm.empty? || nm == 'Layer0') ? 'Untagged' : nm
    end

    def tr_flipped?(tr)
      a = tr.to_a
      # Column-major 3x3 determinant
      det = a[0] * (a[5] * a[10] - a[9] * a[6]) -
            a[4] * (a[1] * a[10] - a[9] * a[2]) +
            a[8] * (a[1] * a[6] - a[5] * a[2])
      det < 0.0
    end

    def collect_entities_mesh(entities, world_tr, vert_map, verts, faces, mat_ref)
      flipped = tr_flipped?(world_tr)
      entities.each do |ent|
        if ent.is_a?(Sketchup::Face)
          if mat_ref[0].empty? && ent.material
            mat_ref[0] = ent.material.name
          end
          pm = ent.mesh(0)
          next if pm.count_polygons == 0

          pts = pm.points.map do |pt|
            wp = pt.transform(world_tr)
            [wp.x.to_f * INCH_TO_MM, wp.y.to_f * INCH_TO_MM, wp.z.to_f * INCH_TO_MM]
          end
          pm.polygons.each do |poly|
            next if poly.length < 3

            idxs = poly.first(3).map do |raw_i|
              p = pts[raw_i.abs - 1]
              key = [(p[0] * 20.0).round, (p[1] * 20.0).round, (p[2] * 20.0).round]
              v_idx = vert_map[key]
              if v_idx.nil?
                v_idx = verts.length
                vert_map[key] = v_idx
                verts << [p[0].round(3), p[1].round(3), p[2].round(3)]
              end
              v_idx
            end
            next if idxs[0] == idxs[1] || idxs[1] == idxs[2] || idxs[2] == idxs[0]

            faces << (flipped ? [idxs[0], idxs[2], idxs[1]] : idxs)
          end
        elsif ent.is_a?(Sketchup::Group)
          collect_entities_mesh(ent.entities, world_tr * ent.transformation, vert_map, verts, faces, mat_ref)
        elsif ent.is_a?(Sketchup::ComponentInstance)
          collect_entities_mesh(ent.definition.entities, world_tr * ent.transformation, vert_map, verts, faces, mat_ref)
        end
      end
    end

    def handle_pull(params)
      model = Sketchup.active_model
      raise 'No active SketchUp model.' unless model

      default_level = (params['default_level'] || 'Level 1').to_s
      tag_filter = (params['tag_filter'] || '').to_s.downcase
      source_id = (params['source_id'] || '').to_s
      if source_id.empty?
        stem = model.title.empty? ? 'live' : model.title
        source_id = "sketchup:#{stem}"
      end

      elements = []
      seen = Hash.new(0)
      unique_key = lambda do |raw|
        k = sanitize_key(raw)
        c = seen[k]
        seen[k] = c + 1
        c == 0 ? k : "#{k}_#{c + 1}"
      end

      model.entities.each do |ent|
        next unless ent.is_a?(Sketchup::Group) || ent.is_a?(Sketchup::ComponentInstance)

        tag = tag_name_of(ent)
        next if !tag_filter.empty? && !tag.downcase.include?(tag_filter)

        kind_label = ent.is_a?(Sketchup::Group) ? 'group' : 'component_instance'
        dname = ent.is_a?(Sketchup::ComponentInstance) ? ent.definition.name : ''
        name = ent.name.to_s.empty? ? dname : ent.name.to_s
        pid = ent.respond_to?(:persistent_id) ? ent.persistent_id.to_i : ent.entityID.to_i

        bp_sync = ent.get_attribute('bimmux', 'sync_key')
        bp_cat = ent.get_attribute('bimmux', 'category')
        bp_lvl = ent.get_attribute('bimmux', 'level')
        bp_type = ent.get_attribute('bimmux', 'type_name')
        bp_uid = ent.get_attribute('bimmux', 'revit_unique_id')
        bp_pjson = ent.get_attribute('bimmux', 'parameters_json')

        mat_name = ent.material ? ent.material.name : ''
        mat_rgb = ent.material && ent.material.color ? [ent.material.color.red, ent.material.color.green, ent.material.color.blue] : nil

        vert_map = {}
        verts = []
        faces = []
        mat_ref = [mat_name.dup]
        sub_ents = ent.is_a?(Sketchup::Group) ? ent.entities : ent.definition.entities
        collect_entities_mesh(sub_ents, ent.transformation, vert_map, verts, faces, mat_ref)
        next if faces.empty?

        skey = unique_key.call(bp_sync && !bp_sync.empty? ? bp_sync : "skp/#{tag}/#{name.empty? ? kind_label : name}_#{pid}")
        cat = (bp_cat && !bp_cat.empty?) ? bp_cat : infer_category(tag, name)
        lvl = (bp_lvl && !bp_lvl.empty?) ? bp_lvl : default_level

        el_params = {}
        if bp_pjson && !bp_pjson.empty?
          begin
            parsed = JSON.parse(bp_pjson)
            el_params.merge!(parsed) if parsed.is_a?(Hash)
          rescue => _e
          end
        end
        el_params['Comments'] ||= "SketchUp live #{kind_label} (#{tag})"

        el = {
          sync_key: skey,
          kind: 'direct_shape',
          name: name.empty? ? skey : name,
          layer: tag,
          level: lvl,
          category: cat,
          mesh: { vertices: verts, faces: faces },
          parameters: el_params,
          extensions: {
            sketchup: {
              entity_type: kind_label,
              tag: tag,
              persistent_id: pid,
              material: mat_ref[0]
            }
          }
        }
        el[:material] = mat_ref[0] unless mat_ref[0].empty?
        el[:extensions][:sketchup][:color_rgb] = mat_rgb if mat_rgb
        el[:extensions][:sketchup][:definition] = dname unless dname.empty?
        el[:extensions][:sketchup][:revit_unique_id] = bp_uid if bp_uid && !bp_uid.empty?
        el[:type_name] = bp_type if bp_type && !bp_type.empty?
        elements << el
      end

      ir = {
        schema_version: '0.1',
        units: 'mm',
        coordinate_system: 'internal',
        source: {
          id: source_id,
          tool: 'sketchup',
          version: BIMMUX_VERSION,
          file: model.path.to_s
        },
        elements: elements
      }

      out_file = params['out_file'].to_s
      if !out_file.empty?
        File.write(out_file, JSON.generate(ir), mode: 'wb')
        { out_file: out_file, count: elements.length }
      else
        ir
      end
    end

    def handle_push(params)
      model = Sketchup.active_model
      raise 'No active SketchUp model.' unless model

      payload_file = params['payload_file'].to_s
      payload = !payload_file.empty? ? JSON.parse(File.read(payload_file, encoding: 'UTF-8')) : (params['payload'] || {})
      source_id = (payload['source_id'] || 'bimmux').to_s
      items = payload['items'] || []
      prune = !!params['prune']
      zoom = !!params['zoom_extents']

      created = 0
      updated = 0
      deleted = 0
      incoming_keys = {}

      model.start_operation('bimmux push', true)
      begin
        existing_by_key = {}
        model.entities.grep(Sketchup::Group).each do |g|
          sk = g.get_attribute('bimmux', 'sync_key')
          existing_by_key[sk] = g if sk && !sk.empty?
        end

        items.each do |item|
          skey = item['sync_key'].to_s
          incoming_keys[skey] = true
          verts = item['vertices_mm'] || []
          faces = item['faces'] || []
          next if verts.empty? || faces.empty?

          old_g = existing_by_key[skey]
          if old_g && old_g.valid?
            old_g.erase!
            updated += 1
          else
            created += 1
          end

          grp = model.entities.add_group
          grp.name = (item['name'] || skey).to_s

          tag_name = (item['tag'] || 'BIMMUX::Geometry').to_s
          layer = model.layers[tag_name] || model.layers.add(tag_name)
          grp.layer = layer

          rgb = item['color_rgb'] || [186, 194, 204]
          mat_key = "#{item['material'] || 'bp'}_#{rgb[0]}_#{rgb[1]}_#{rgb[2]}"
          mat = model.materials[mat_key] || model.materials.add(mat_key)
          mat.color = Sketchup::Color.new(rgb[0].to_i, rgb[1].to_i, rgb[2].to_i)
          grp.material = mat

          pm = Geom::PolygonMesh.new(verts.length, faces.length)
          verts.each do |v|
            pm.add_point(Geom::Point3d.new(v[0].to_f * MM_TO_INCH, v[1].to_f * MM_TO_INCH, v[2].to_f * MM_TO_INCH))
          end
          faces.each do |f|
            next if f.length < 3 || f[0] == f[1] || f[1] == f[2] || f[2] == f[0]

            pm.add_polygon(f[0].to_i + 1, f[1].to_i + 1, f[2].to_i + 1)
          end
          # 4 = Geom::PolygonMesh::AUTO_SOFTEN (hides coplanar triangulation diagonals, keeps sharp corners)
          grp.entities.fill_from_mesh(pm, true, 4)

          grp.set_attribute('bimmux', 'sync_key', skey)
          grp.set_attribute('bimmux', 'source_id', source_id)
          grp.set_attribute('bimmux', 'kind', item['kind'].to_s)
          grp.set_attribute('bimmux', 'category', item['category'].to_s)
          grp.set_attribute('bimmux', 'level', item['level'].to_s)
          grp.set_attribute('bimmux', 'type_name', item['type_name'].to_s) unless item['type_name'].to_s.empty?
          grp.set_attribute('bimmux', 'revit_unique_id', item['revit_unique_id'].to_s) unless item['revit_unique_id'].to_s.empty?
          if item['parameters'].is_a?(Hash) && !item['parameters'].empty?
            grp.set_attribute('bimmux', 'parameters_json', JSON.generate(item['parameters']))
          end
        end

        if prune
          existing_by_key.each do |sk, g|
            next if incoming_keys[sk] || !g.valid?
            next unless g.get_attribute('bimmux', 'source_id').to_s == source_id

            g.erase!
            deleted += 1
          end
        end

        model.active_view.zoom_extents if zoom
        model.commit_operation
      rescue => e
        model.abort_operation
        raise e
      end

      {
        source_id: source_id,
        created: created,
        updated: updated,
        deleted: deleted,
        total: items.length
      }
    end

    def handle_capture(params)
      model = Sketchup.active_model
      raise 'No active SketchUp model.' unless model

      out_path = params['out_path'].to_s
      raise 'out_path is required' if out_path.empty?

      w = (params['width'] || 1400).to_i
      h = (params['height'] || 900).to_i
      iso = !!params['iso']

      view = model.active_view
      if iso
        bb = model.bounds
        unless bb.empty?
          ctr = bb.center
          diag = [bb.diagonal.to_f, 100.0].max
          eye = Geom::Point3d.new(ctr.x + diag * 0.9, ctr.y - diag * 0.9, ctr.z + diag * 0.65)
          cam = Sketchup::Camera.new(eye, ctr, Z_AXIS, true, 35.0)
          view.camera = cam
          view.zoom_extents
        end
      end

      ok = view.write_image(
        filename: out_path,
        width: w,
        height: h,
        antialias: true,
        transparent: false
      )
      raise "write_image failed for #{out_path}" unless ok && File.exist?(out_path)

      {
        out_path: out_path,
        width: w,
        height: h,
        file_size_bytes: File.size(out_path)
      }
    end

    def handle_exec(params)
      unless ENV['BIMMUX_SKETCHUP_ALLOW_EXEC'] == '1'
        raise 'exec is disabled by default for security; set BIMMUX_SKETCHUP_ALLOW_EXEC=1 before starting SketchUp to opt in.'
      end

      model = Sketchup.active_model
      raise 'No active SketchUp model.' unless model

      code = params['code'].to_s
      buf = StringIO.new
      old_stdout = $stdout
      $stdout = buf
      res = nil
      model.start_operation('bimmux exec', true)
      begin
        res = eval(code, TOPLEVEL_BINDING, '(bimmux-exec)', 1)
        model.commit_operation
      rescue => e
        model.abort_operation
        raise e
      ensure
        $stdout = old_stdout
      end
      { result: res.inspect, stdout: buf.string }
    end
  end

  class QuitObserver < Sketchup::AppObserver
    def onQuit
      BimmuxBridge.stop
    end
  end

  unless file_loaded?(__FILE__)
    start
    file_loaded(__FILE__)
  end
end
