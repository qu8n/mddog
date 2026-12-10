-- The mddog viewer in a Neovim window. `mdd --nvim` runs the viewer as an RPC job, one for each preview, and keeps
-- all of its state. This file only passes Neovim's events to it, and does in Neovim what it asks: draw the window's
-- text, copy, open a link, close.

local M = {}

M.config = {
  -- The mdd program.
  cmd = 'mdd',
  -- Open a preview for each Markdown buffer that is opened.
  auto = true,
  -- The key that switches between the preview beside the source and the preview alone. Empty for none.
  toggle_key = '<leader>mp',
  -- The terminal's cell size in pixels, { width, height }. Nil reads it from the terminal Neovim runs in.
  cell_size = nil,
  -- Links and buttons under the mouse light up as in the viewer. Sets 'mousemoveevent'.
  hover = true,
}

local ns = vim.api.nvim_create_namespace('mddog')
local attach_source, reclaim
-- The previews, by id.
local previews = {}
local next_id = 0

local function by_source(buf)
  for _, p in pairs(previews) do
    if p.src == buf then
      return p
    end
  end
end

local function by_win(win)
  for _, p in pairs(previews) do
    if p.win == win then
      return p
    end
  end
end

local function notify(p, method, ...)
  if p.chan then
    pcall(vim.rpcnotify, p.chan, method, ...)
  end
end

local function buffer_text(buf)
  return table.concat(vim.api.nvim_buf_get_lines(buf, 0, -1, false), '\n') .. '\n'
end

-- The window's place on the screen and its size, in cells from 0.
local function geometry(win)
  local pos = vim.api.nvim_win_get_position(win)
  return { row = pos[1], col = pos[2], rows = vim.api.nvim_win_get_height(win), cols = vim.api.nvim_win_get_width(win) }
end

local function same(a, b)
  return a and b and a.row == b.row and a.col == b.col and a.rows == b.rows and a.cols == b.cols
end

-- The process of the terminal interface, whose terminal mdd reads the cell size from.
local function tui_pid()
  for _, ui in ipairs(vim.api.nvim_list_uis()) do
    if ui.stdout_tty and ui.chan then
      local ok, info = pcall(vim.api.nvim_get_chan_info, ui.chan)
      local attrs = ok and info.client and info.client.attributes
      if attrs and attrs.pid then
        return tonumber(attrs.pid)
      end
    end
  end
end

-- How many rows and columns a float's border adds to it. Neovim gives a border as its eight characters from the top
-- left corner clockwise, or fewer that repeat, and a side with an empty character has none.
local function border_cells(border)
  if type(border) ~= 'table' or #border == 0 then
    return 0, 0
  end
  local function side(i)
    local c = border[(i - 1) % #border + 1]
    return (type(c) == 'table' and c[1] or c) ~= '' and 1 or 0
  end
  return side(2) + side(6), side(8) + side(4)
end

-- The cells of the window that something of Neovim's covers: a float over it, the completion menu, or all of it
-- while another tab shows. Each is { row, col, rows, cols }, counted from the window's first cell. mdd places the
-- page's images around them.
local function covered(p)
  local g = p.geom
  if vim.api.nvim_get_current_tabpage() ~= vim.api.nvim_win_get_tabpage(p.win) then
    return { { 0, 0, g.rows, g.cols } }
  end
  local holes = {}
  local function over(row, col, h, w)
    local r0, r1 = math.max(row, g.row), math.min(row + h, g.row + g.rows)
    local c0, c1 = math.max(col, g.col), math.min(col + w, g.col + g.cols)
    if r0 < r1 and c0 < c1 then
      holes[#holes + 1] = { r0 - g.row, c0 - g.col, r1 - r0, c1 - c0 }
    end
  end
  for _, w in ipairs(vim.api.nvim_tabpage_list_wins(0)) do
    local cfg = vim.api.nvim_win_get_config(w)
    if cfg.relative ~= '' and not cfg.hide then
      local pos = vim.api.nvim_win_get_position(w)
      -- The position is the float's outer corner: its border, on the sides that have one, is inside it.
      local rows, cols = border_cells(cfg.border)
      over(pos[1], pos[2], vim.api.nvim_win_get_height(w) + rows, vim.api.nvim_win_get_width(w) + cols)
    end
  end
  if vim.fn.pumvisible() == 1 then
    local m = vim.fn.pum_getpos()
    if m.row then
      over(m.row, m.col, m.height, m.width + (m.scrollbar and 1 or 0))
    end
  end
  return holes
end

-- Tells each preview where its window is now and whether it is covered.
local function check()
  for _, p in pairs(previews) do
    if p.win and vim.api.nvim_win_is_valid(p.win) and vim.api.nvim_win_get_buf(p.win) ~= p.buf then
      reclaim(p)
    elseif p.chan and p.win and vim.api.nvim_win_is_valid(p.win) then
      local g = geometry(p.win)
      if not same(g, p.geom) then
        p.geom = g
        notify(p, 'resize', g)
      end
      local holes = covered(p)
      if not vim.deep_equal(holes, p.holes or {}) then
        p.holes = holes
        notify(p, 'cover', holes)
      end
      if p.redrawn then
        p.redrawn = false
        notify(p, 'redrawn')
      end
    end
  end
end

local check_due = false
local function check_soon()
  if not check_due then
    check_due = true
    vim.schedule(function()
      check_due = false
      check()
    end)
  end
end

-- Frees every image mdd could have sent, from the id block it named at start. Neovim sends it to the terminal
-- itself, so it holds whatever became of mdd.
local function free_images(p)
  if p.ids then
    pcall(vim.api.nvim_ui_send, string.format('\27_Ga=d,d=R,x=%d,y=%d,q=2\27\\', p.ids[1], p.ids[2]))
  end
end

-- Hides the cursor while it is in the preview: the page shows the viewer's own.
local saved_guicursor
local function hide_cursor(hide)
  if hide and not saved_guicursor then
    saved_guicursor = vim.o.guicursor
    vim.api.nvim_set_hl(0, 'MddogCursor', { blend = 100, reverse = true })
    vim.o.guicursor = 'a:MddogCursor/MddogCursor'
  elseif not hide and saved_guicursor then
    vim.o.guicursor = saved_guicursor
    saved_guicursor = nil
  end
end

-- Ends preview `p`, however it ends: its window closed, its buffer left the window, its source went, or mdd quit.
local function close(p)
  if p.closed then
    return
  end
  p.closed = true
  previews[p.id] = nil
  if p.chan then
    -- mdd takes its images off the screen and quits; stopped only if it hasn't by then.
    local chan = p.chan
    notify(p, 'stop')
    p.chan = nil
    vim.defer_fn(function()
      pcall(vim.fn.jobstop, chan)
    end, 2000)
  end
  for _, g in ipairs({ p.augroup, p.srcgroup }) do
    pcall(vim.api.nvim_del_augroup_by_id, g)
  end
  -- The window goes only while it still shows the page: one that took another buffer (`:edit!`) is the user's now.
  if p.win and vim.api.nvim_win_is_valid(p.win) then
    if vim.api.nvim_win_get_buf(p.win) ~= p.buf then
      -- A buffer the page couldn't hand on: the window is the user's now, with its own numbers and colors back.
      for k, v in pairs(p.had or {}) do
        pcall(function()
          vim.wo[p.win][k] = v
        end)
      end
    elseif #vim.api.nvim_list_wins() > 1 then
      pcall(vim.api.nvim_win_close, p.win, true)
    end
  end
  if p.buf and vim.api.nvim_buf_is_valid(p.buf) then
    pcall(vim.api.nvim_buf_delete, p.buf, { force = true })
  end
  -- Its WinEnter went with its autocmds: the cursor it hid shows again, unless another page has it.
  local q = by_win(vim.api.nvim_get_current_win())
  hide_cursor(q ~= nil and not q.prompt)
end


local function preview_buffer()
  local buf = vim.api.nvim_create_buf(false, true)
  for k, v in pairs({ buftype = 'nofile', bufhidden = 'hide', swapfile = false, modifiable = false, filetype = 'mddog', undolevels = -1 }) do
    vim.bo[buf][k] = v
  end
  return buf
end

-- Styles the page's window. Returns what the window had, for a window that outlives the page.
local function style_window(win)
  local o = {
    number = false,
    relativenumber = false,
    signcolumn = 'no',
    foldcolumn = '0',
    statuscolumn = '',
    list = false,
    wrap = false,
    cursorline = false,
    cursorcolumn = false,
    spell = false,
    colorcolumn = '',
    scrolloff = 0,
    sidescrolloff = 0,
    fillchars = 'eob: ',
    winhighlight = 'Normal:MddogNormal,NormalNC:MddogNormal,EndOfBuffer:MddogNormal',
  }
  local had = {}
  for k, v in pairs(o) do
    had[k] = vim.wo[win][k]
    vim.wo[win][k] = v
  end
  return had
end

local function source_win(p)
  if p.srcwin and vim.api.nvim_win_is_valid(p.srcwin) and vim.api.nvim_win_get_buf(p.srcwin) == p.src then
    return p.srcwin
  end
  for _, w in ipairs(vim.api.nvim_tabpage_list_wins(0)) do
    if vim.api.nvim_win_get_buf(w) == p.src then
      return w
    end
  end
end

-- Follows the edits of the preview's source buffer, and closes the preview with it.
attach_source = function(p)
  if p.srcgroup then
    vim.api.nvim_del_augroup_by_id(p.srcgroup)
  end
  p.srcgroup = vim.api.nvim_create_augroup('mddog_src_' .. p.id, {})
  local src = p.src
  vim.api.nvim_create_autocmd({ 'TextChanged', 'TextChangedI' }, {
    group = p.srcgroup,
    buffer = src,
    callback = function()
      notify(p, 'text', buffer_text(src))
    end,
  })
  vim.api.nvim_create_autocmd({ 'BufWipeout', 'BufUnload' }, {
    group = p.srcgroup,
    buffer = src,
    callback = function()
      close(p)
    end,
  })
end

-- The preview of window `srcwin` shows buffer `src` from now on, as the window does.
local function retarget(p, src)
  p.src = src
  attach_source(p)
  local file = vim.api.nvim_buf_get_name(src)
  local top = vim.api.nvim_win_is_valid(p.srcwin) and vim.fn.line('w0', p.srcwin) or 1
  -- mdd has the window's top line with the buffer: the scroll that showing the buffer reports later isn't sent
  -- again, where it would take the page off a link's heading.
  p.led = top
  notify(p, 'retarget', { file = file, name = vim.fn.fnamemodify(file, ':t'), text = buffer_text(src), top = top, link = p.linking == true })
end

-- The preview whose source is shown in `win`.
local function by_srcwin(win)
  for _, p in pairs(previews) do
    if p.srcwin == win and p.win and vim.api.nvim_win_is_valid(p.win) then
      return p
    end
  end
end

-- Opens a preview of buffer `src` beside window `srcwin`, keeping the cursor in the source. In a window that
-- already has a preview, that preview shows `src` instead.
function M.open(src, srcwin)
  src = (src == nil or src == 0) and vim.api.nvim_get_current_buf() or src
  srcwin = srcwin or vim.api.nvim_get_current_win()
  -- A buffer in a page's window is on its way to the source's window, whose page takes it.
  if by_source(src) or by_win(srcwin) then
    return
  end
  local q = by_srcwin(srcwin)
  if q then
    retarget(q, src)
    return
  end
  if #vim.api.nvim_list_uis() == 0 then
    -- Started with a file: the terminal interface attaches after the buffer loads.
    vim.api.nvim_create_autocmd('UIEnter', {
      once = true,
      callback = function()
        vim.schedule(function()
          if vim.api.nvim_buf_is_valid(src) and vim.api.nvim_win_is_valid(srcwin) then
            M.open(src, srcwin)
          end
        end)
      end,
    })
    return
  end
  if M.config.hover then
    vim.o.mousemoveevent = true
  end
  next_id = next_id + 1
  local p = { id = next_id, src = src, srcwin = srcwin, buf = preview_buffer() }
  previews[p.id] = p
  vim.api.nvim_win_call(srcwin, function()
    vim.cmd('rightbelow vsplit')
    p.win = vim.api.nvim_get_current_win()
  end)
  vim.api.nvim_win_set_buf(p.win, p.buf)
  p.had = style_window(p.win)
  vim.api.nvim_set_current_win(srcwin)
  p.geom = geometry(p.win)
  local ok, chan = pcall(vim.fn.jobstart, { M.config.cmd, '--nvim' }, {
    rpc = true,
    on_stderr = function(_, data)
      local msg = vim.trim(table.concat(data or {}, '\n'))
      if msg ~= '' then
        p.stderr = (p.stderr or '') .. msg .. '\n'
      end
    end,
    on_exit = function(_, code)
      -- Whatever ended mdd, nothing it sent stays on the screen.
      free_images(p)
      if previews[p.id] == p then
        p.chan = nil
        if code ~= 0 and p.stderr then
          vim.notify(vim.trim(p.stderr), vim.log.levels.ERROR)
        end
        close(p)
      end
    end,
  })
  if not ok or chan <= 0 then
    local why = not ok and tostring(chan) or chan == -1 and 'not executable' or 'invalid arguments'
    vim.notify('mddog: can\'t run ' .. M.config.cmd .. ': ' .. why .. ' (set cmd in require("mddog").setup)', vim.log.levels.ERROR)
    close(p)
    return
  end
  p.chan = chan
  local file = vim.api.nvim_buf_get_name(src)
  notify(p, 'start', {
    id = p.id,
    file = file,
    name = vim.fn.fnamemodify(file, ':t'),
    text = buffer_text(src),
    win = p.geom,
    pid = tui_pid(),
    cell = M.config.cell_size,
  })
  p.augroup = vim.api.nvim_create_augroup('mddog_' .. p.id, {})
  local au = function(ev, opts)
    opts.group = p.augroup
    vim.api.nvim_create_autocmd(ev, opts)
  end
  attach_source(p)
  au('WinScrolled', {
    callback = function()
      local w = source_win(p)
      if w and vim.v.event[tostring(w)] then
        local top = vim.fn.line('w0', w)
        -- The preview scrolled the source there: it needn't follow back.
        if top ~= p.led then
          notify(p, 'source', top)
        end
        p.led = nil
      end
      -- The preview's buffer is the window's height: it never scrolls.
      if vim.v.event[tostring(p.win)] and vim.api.nvim_win_is_valid(p.win) then
        vim.api.nvim_win_call(p.win, function()
          vim.fn.winrestview({ topline = 1, leftcol = 0 })
        end)
      end
      check_soon()
    end,
  })
  -- The page's buffer goes only when the preview ends, or when `:bdelete` and the like take it.
  au({ 'BufDelete', 'BufUnload', 'BufWipeout' }, {
    buffer = p.buf,
    callback = function()
      vim.schedule(function()
        close(p)
      end)
    end,
  })
  au('WinClosed', {
    pattern = tostring(p.win),
    callback = function()
      vim.schedule(function()
        close(p)
      end)
    end,
  })
  au({ 'WinEnter', 'WinLeave' }, {
    callback = function()
      vim.schedule(function()
        hide_cursor(vim.api.nvim_get_current_win() == p.win and not p.prompt)
      end)
    end,
  })
end

-- A window for the source, left of the page shown alone, with the options the source's window had.
local function new_source_window(p)
  vim.api.nvim_win_call(p.win, function()
    vim.cmd('leftabove vsplit')
    p.srcwin = vim.api.nvim_get_current_win()
  end)
  for k, v in pairs(p.had or {}) do
    pcall(function()
      vim.wo[p.srcwin][k] = v
    end)
  end
  return p.srcwin
end

-- Buffer `buf` is in the source's window now. A Markdown one: the page shows it. Any other: the page ends, since a
-- page beside a file it doesn't show could no longer be closed or toggled from that window.
local function source_took(p, buf)
  if p.closed or p.src == buf then
    return
  end
  if vim.bo[buf].filetype == 'markdown' then
    retarget(p, buf)
  else
    vim.schedule(function()
      close(p)
    end)
  end
end

-- Another buffer in the page's window (a picker's `:edit`, `:bnext`, a jump back) goes to the source's window,
-- with the cursor where it was put, and the page comes back. With the page alone, a source window opens for it.
reclaim = function(p)
  if p.closed or not vim.api.nvim_win_is_valid(p.win) then
    return
  end
  local buf = vim.api.nvim_win_get_buf(p.win)
  if buf == p.buf then
    return
  end
  if not vim.api.nvim_buf_is_valid(p.buf) then
    close(p)
    return
  end
  local cursor = vim.api.nvim_win_get_cursor(p.win)
  vim.api.nvim_win_set_buf(p.win, p.buf)
  local w = source_win(p) or (p.srcwin and vim.api.nvim_win_is_valid(p.srcwin) and p.srcwin) or new_source_window(p)
  p.srcwin = w
  -- The buffer brings the options of the window it was last in, the page's: the source's window keeps its own.
  local own = {}
  for k in pairs(p.had or {}) do
    own[k] = vim.wo[w][k]
  end
  vim.api.nvim_win_set_buf(w, buf)
  for k, v in pairs(own) do
    pcall(function()
      vim.wo[w][k] = v
    end)
  end
  pcall(vim.api.nvim_win_set_cursor, w, cursor)
  vim.api.nvim_set_current_win(w)
  source_took(p, buf)
  check_soon()
end

function M.close(src)
  local win = vim.api.nvim_get_current_win()
  local p = by_source((src == nil or src == 0) and vim.api.nvim_get_current_buf() or src) or by_win(win) or by_srcwin(win)
  if p then
    close(p)
  end
end

-- Switches between the preview beside its source and the preview alone, or opens one.
function M.toggle()
  local cur = vim.api.nvim_get_current_win()
  local p = by_win(cur) or by_source(vim.api.nvim_get_current_buf())
  if not p then
    -- From another window (a file tree, a terminal): the page in this tab, if there is one.
    local tab = vim.api.nvim_get_current_tabpage()
    for _, q in pairs(previews) do
      if vim.api.nvim_win_is_valid(q.win) and vim.api.nvim_win_get_tabpage(q.win) == tab then
        p = q
        break
      end
    end
  end
  if not p then
    if vim.bo.filetype == 'markdown' then
      M.open()
    end
    return
  end
  local w = source_win(p)
  if w and vim.api.nvim_win_is_valid(p.win) then
    -- The source's window closes; the buffer stays loaded with its undo history and unsaved changes.
    vim.bo[p.src].bufhidden = ''
    p.srcwin = nil
    -- Closed as the current window, as a user would close it: BufWinLeave autocommands such as `mkview` act on
    -- the current window, and from the page that is a buffer with no file.
    vim.api.nvim_set_current_win(w)
    vim.api.nvim_win_close(w, false)
    vim.api.nvim_set_current_win(p.win)
  elseif vim.api.nvim_win_is_valid(p.win) then
    vim.api.nvim_win_set_buf(new_source_window(p), p.src)
    vim.api.nvim_set_current_win(p.srcwin)
  end
  check_soon()
end

-- Calls from mdd. `id` is the preview's.
local handlers = {}

-- The normal-mode mappings Neovim itself makes, which a viewer key may hide in the preview. Read once from a clean
-- Neovim of the same version.
local defaults
local function default_maps()
  if not defaults then
    defaults = {}
    local code = 'io.stdout:write(vim.json.encode(vim.tbl_map(function(m) return m.lhs end, vim.api.nvim_get_keymap("n"))))'
    local ok, r = pcall(function()
      return vim.system({ vim.v.progpath, '--clean', '--headless', '-c', 'lua ' .. code, '-c', 'qa!' }):wait(5000)
    end)
    if ok and r.code == 0 then
      for _, lhs in ipairs(vim.json.decode(r.stdout)) do
        defaults[lhs] = true
      end
    end
  end
  return defaults
end

local MOUSE_DESC = 'mddog: the mouse over a preview'
local map_mouse

-- Whether the user maps `key` (raw), or a longer key that starts with it, so Neovim's mapping wins over the viewer's.
local function taken(key)
  local d = default_maps()
  for _, m in ipairs(vim.api.nvim_get_keymap('n')) do
    local raw = m.lhsraw or vim.api.nvim_replace_termcodes(m.lhs, true, true, true)
    if not d[m.lhs] and m.desc ~= MOUSE_DESC and raw:sub(1, #key) == key then
      return true
    end
  end
  return false
end

-- The mouse goes to the preview under it, focused or not, and a drag to the window it started in. Everywhere else
-- it does what it does in Neovim. Mapped once for all previews, unless Neovim maps the key already.
local mouse_mapped = {}
local pressed -- The preview a drag started in.
map_mouse = function(lhs)
  if mouse_mapped[lhs] then
    return
  end
  mouse_mapped[lhs] = true
  local key = vim.api.nvim_replace_termcodes(lhs, true, true, true)
  if taken(key) then
    return
  end
  local press, follow = lhs:find('Mouse') and not lhs:find('MouseMove'), lhs:find('Drag') or lhs:find('Release')
  -- Moving and turning the wheel also work while typing in the source.
  local modes = (lhs:find('Wheel') or lhs:find('MouseMove')) and { 'n', 'i' } or 'n'
  vim.keymap.set(modes, lhs, function()
    local m = vim.fn.getmousepos()
    local p = by_win(m.winid)
    if follow then
      p = pressed
      if lhs:find('Release') then
        pressed = nil
      end
    elseif press then
      pressed = p
    end
    if not (p and p.win and vim.api.nvim_win_is_valid(p.win)) then
      if not lhs:find('MouseMove') then
        vim.api.nvim_feedkeys(key, 'n', false)
      end
      return
    end
    if press and vim.api.nvim_get_current_win() ~= p.win then
      vim.api.nvim_set_current_win(p.win)
    end
    -- Past the window's edge while dragging: its nearest cell.
    local pos = vim.api.nvim_win_get_position(p.win)
    local col = math.max(1, math.min(m.screencol - pos[2], vim.api.nvim_win_get_width(p.win)))
    local row = math.max(1, math.min(m.screenrow - pos[1], vim.api.nvim_win_get_height(p.win)))
    notify(p, 'key', lhs, col, row)
  end, { silent = true, desc = MOUSE_DESC })
end

-- The block of image ids mdd sends from, said before its first image.
function handlers.ids(p, first, last)
  p.ids = { first, last }
end

function handlers.keys(p, keys, prompt_keys)
  local opens = {}
  for _, k in ipairs(prompt_keys or {}) do
    opens[k] = true
  end
  local leaders = { [vim.g.mapleader or '\\'] = true, [vim.g.maplocalleader or ''] = true }
  for _, lhs in ipairs(keys) do
    local key = vim.api.nvim_replace_termcodes(lhs, true, true, true)
    local mouse = lhs:find('Mouse') or lhs:find('Drag') or lhs:find('Release') or lhs:find('Wheel')
    if mouse then
      map_mouse(lhs)
    elseif not leaders[key] and not taken(key) then
      vim.keymap.set('n', lhs, function()
        if opens[lhs] then
          -- The prompt opens now, not when mdd answers: the keys typed after this one go to it.
          p.prompt_key = (p.prompt_key or 0) + 1
          p.asked = p.prompt_key
          p.prompt = true
          notify(p, 'key', lhs, vim.NIL, vim.NIL, p.prompt_key)
        else
          notify(p, 'key', lhs)
        end
      end, { buffer = p.buf, nowait = true, silent = true })
    end
  end
end

function handlers.draw(p, rows, cursor, normal, groups)
  for _, g in ipairs(groups) do
    vim.api.nvim_set_hl(0, g.name, { fg = g.fg, bg = g.bg, bold = g.bold })
  end
  vim.api.nvim_set_hl(0, 'MddogNormal', { fg = normal.fg, bg = normal.bg })
  if not vim.api.nvim_buf_is_valid(p.buf) then
    return
  end
  local lines = {}
  for i, r in ipairs(rows) do
    lines[i] = r[1]
  end
  vim.bo[p.buf].modifiable = true
  vim.api.nvim_buf_set_lines(p.buf, 0, -1, false, lines)
  vim.bo[p.buf].modifiable = false
  vim.api.nvim_buf_clear_namespace(p.buf, ns, 0, -1)
  for i, r in ipairs(rows) do
    for _, h in ipairs(r[2]) do
      vim.api.nvim_buf_set_extmark(p.buf, ns, i - 1, h[1], { end_col = h[2], hl_group = h[3] })
    end
    for _, l in ipairs(r[3]) do
      vim.api.nvim_buf_set_extmark(p.buf, ns, i - 1, l[1], { end_col = l[2], url = l[3] })
    end
  end
  local shown = cursor ~= vim.NIL and cursor ~= nil
  -- A frame drawn before mdd saw the last prompt key doesn't close the prompt.
  if not p.asked then
    p.prompt = shown
  end
  if vim.api.nvim_win_is_valid(p.win) then
    vim.api.nvim_win_set_cursor(p.win, shown and { cursor[1] + 1, cursor[2] } or { 1, 0 })
    if vim.api.nvim_get_current_win() == p.win then
      hide_cursor(not shown)
    end
  end
end

-- Whether a prompt key, the `n`th, opened the viewer's prompt.
function handlers.prompt(p, n, open)
  if n == p.asked then
    p.asked = nil
    p.prompt = open
  end
end

function handlers.copy(_, text)
  pcall(vim.fn.setreg, '+', text)
  vim.fn.setreg('"', text)
end

function handlers.open_url(_, url)
  vim.ui.open(url)
end

-- A link to another file: it opens in the source's window. A Markdown file's preview takes it (see `retarget`).
function handlers.open_file(p, path, line)
  local w = source_win(p) or p.srcwin
  if not (w and vim.api.nvim_win_is_valid(w)) then
    M.toggle()
    w = p.srcwin
  end
  if not (w and vim.api.nvim_win_is_valid(w)) then
    return
  end
  vim.api.nvim_set_current_win(w)
  p.linking = true
  local ok, err = pcall(vim.cmd.edit, vim.fn.fnameescape(path))
  p.linking = false
  if not ok then
    vim.notify(err, vim.log.levels.ERROR)
    return
  end
  if type(line) == 'number' then
    pcall(vim.api.nvim_win_set_cursor, w, { line, 0 })
  end
end

-- The page landed on a link's heading at source line `line`, with line `top` at its top: the cursor goes to the
-- heading, and the window shows the same lines.
function handlers.land(p, line, top)
  local w = source_win(p)
  if not w then
    return
  end
  local before = vim.fn.line('w0', w)
  vim.api.nvim_win_call(w, function()
    pcall(vim.api.nvim_win_set_cursor, w, { line, 0 })
    local view = vim.fn.winsaveview()
    view.topline = math.min(top, line)
    vim.fn.winrestview(view)
  end)
  local after = vim.fn.line('w0', w)
  if after ~= before then
    p.led = after
  end
end

-- The page scrolled in the preview: the source's window shows the same place, with its cursor where it was. The
-- cursor stays on the screen, 'scrolloff' from its edges, so the window scrolls only as far as that lets it. Counted
-- in screen rows, so wrapped lines and folds count as Neovim draws them.
function handlers.scroll_source(p, line)
  local w = source_win(p)
  if not w then
    return
  end
  local before = vim.fn.line('w0', w)
  local view = vim.api.nvim_win_call(w, vim.fn.winsaveview)
  local last = vim.api.nvim_buf_line_count(vim.api.nvim_win_get_buf(w))
  local height = vim.api.nvim_win_get_height(w)
  local so = math.min(vim.wo[w].scrolloff, math.floor((height - 1) / 2))
  local function rows(from, to)
    return vim.api.nvim_win_text_height(w, { start_row = from - 1, end_row = to - 1 }).all
  end
  local top = math.max(1, math.min(line, view.lnum - so))
  -- Down far enough that the cursor's row and the margin of rows below it fit. Near the end there is less below.
  local margin = math.min(so, rows(view.lnum, last) - 1)
  while top < view.lnum and rows(top, view.lnum - 1) + 1 + margin > height do
    top = top + 1
  end
  if top ~= view.topline then
    view.topline = top
    view.topfill = 0
    vim.api.nvim_win_call(w, function()
      vim.fn.winrestview(view)
    end)
  end
  -- Read back as Neovim settles it, so the scroll it reports isn't sent back.
  local after = vim.fn.line('w0', w)
  if after ~= before then
    p.led = after
  end
end

function handlers.close(p)
  close(p)
end

function handlers.edit(p, line)
  local w = source_win(p)
  if not w then
    M.toggle()
    w = source_win(p)
  end
  if w then
    vim.api.nvim_set_current_win(w)
    pcall(vim.api.nvim_win_set_cursor, w, { line, 0 })
  end
end

-- mdd won't run in this terminal. Said once: Markdown buffers opened after this don't open a preview on their own.
local refused = false
function handlers.fail(p, why)
  refused = true
  vim.notify(why, vim.log.levels.ERROR)
  p.stderr = nil
  close(p)
end

function M._rust(id, what, ...)
  local p = previews[id]
  if p and handlers[what] then
    handlers[what](p, ...)
  end
end

-- The toggle key everywhere else too: from a file tree or a terminal, it toggles the page of the tab. Not over a
-- mapping of the user's own.
local global_key
local function map_global()
  local key = M.config.toggle_key
  if key == global_key then
    return
  end
  if global_key then
    pcall(vim.keymap.del, 'n', global_key)
    global_key = nil
  end
  if key ~= '' and vim.fn.maparg(key, 'n') == '' then
    vim.keymap.set('n', key, M.toggle, { desc = 'mddog: preview beside or alone' })
    global_key = key
  end
end

function M.setup(opts)
  M.config = vim.tbl_extend('force', M.config, opts or {})
  if vim.g.loaded_mddog then
    map_global()
  end
end

local function map_toggle(buf)
  if M.config.toggle_key ~= '' then
    vim.keymap.set('n', M.config.toggle_key, M.toggle, { buffer = buf, desc = 'mddog: preview beside or alone' })
  end
end

-- Set up once, by plugin/mddog.lua.
function M._init()
  local group = vim.api.nvim_create_augroup('mddog', {})
  -- While the viewer's prompt is open, every key typed in the preview goes to it, past Neovim's mappings.
  vim.on_key(function(_, typed)
    local p = by_win(vim.api.nvim_get_current_win())
    if not (p and p.prompt) or not typed or typed == '' then
      return
    end
    local keys = vim.fn.keytrans(typed)
    -- The mouse keeps its mappings: a click on another window goes there, and the preview's own carry a position.
    if keys:find('Mouse') or keys:find('Drag') or keys:find('Release') or keys:find('Wheel') then
      return
    end
    if keys == '<CR>' or keys == '<Esc>' or keys == '<C-C>' then
      -- These always close the prompt: the keys after them are Neovim's again at once, not when mdd answers.
      p.prompt_key = (p.prompt_key or 0) + 1
      p.asked = p.prompt_key
      p.prompt = false
      notify(p, 'key', keys, vim.NIL, vim.NIL, p.prompt_key)
      return ''
    end
    notify(p, 'typed', keys)
    return ''
  end, vim.api.nvim_create_namespace('mddog_prompt'))
  vim.api.nvim_create_autocmd('TermResponse', {
    group = group,
    callback = function(ev)
      local seq = ev.data and ev.data.sequence
      if seq then
        for _, p in pairs(previews) do
          notify(p, 'term', seq)
        end
      end
    end,
  })
  -- Neovim quitting doesn't wait for mdd: the images go now, while the terminal still listens to Neovim.
  vim.api.nvim_create_autocmd('VimLeavePre', {
    group = group,
    callback = function()
      for _, p in pairs(previews) do
        free_images(p)
      end
    end,
  })
  vim.api.nvim_create_autocmd({ 'VimResized', 'WinResized', 'WinNew', 'TabEnter', 'CompleteChanged', 'CompleteDone' }, {
    group = group,
    callback = check_soon,
  })
  vim.api.nvim_create_autocmd('FileType', {
    group = group,
    pattern = 'markdown',
    callback = function(ev)
      map_toggle(ev.buf)
      if M.config.auto and not refused and vim.bo[ev.buf].buftype == '' then
        vim.schedule(function()
          if vim.api.nvim_buf_is_valid(ev.buf) and vim.api.nvim_get_current_buf() == ev.buf then
            M.open(ev.buf)
          end
        end)
      end
    end,
  })
  -- Another buffer in a page's window goes to its source's; in a source's window, the page follows it or ends.
  vim.api.nvim_create_autocmd('BufWinEnter', {
    group = group,
    callback = function(ev)
      local win = vim.api.nvim_get_current_win()
      if vim.api.nvim_win_get_buf(win) ~= ev.buf then
        return
      end
      local page = by_win(win)
      if page then
        if ev.buf ~= page.buf then
          -- After the command that put it there is done, so its cursor moves come too.
          vim.schedule(function()
            reclaim(page)
          end)
        end
        return
      end
      local p = by_srcwin(win)
      if not p and vim.bo[ev.buf].buftype == '' and vim.api.nvim_buf_get_name(ev.buf) ~= '' then
        -- A file in a new window beside a page shown alone (a file tree opens one there, as it can't use the page's
        -- window): that window is the page's source now, as if the page had been beside it.
        local tab = vim.api.nvim_get_current_tabpage()
        for _, q in pairs(previews) do
          if q.win ~= win and vim.api.nvim_win_is_valid(q.win) and vim.api.nvim_win_get_tabpage(q.win) == tab and not (q.srcwin and vim.api.nvim_win_is_valid(q.srcwin)) then
            q.srcwin = win
            p = q
            break
          end
        end
      end
      if p then
        source_took(p, ev.buf)
      end
    end,
  })
  vim.api.nvim_create_autocmd('FileType', {
    group = group,
    pattern = 'mddog',
    callback = function(ev)
      map_toggle(ev.buf)
    end,
  })
  map_global()
  -- Markdown buffers opened before the plugin loaded (files on the command line, a late load) get the key too.
  for _, buf in ipairs(vim.api.nvim_list_bufs()) do
    if vim.api.nvim_buf_is_loaded(buf) and vim.bo[buf].filetype == 'markdown' then
      map_toggle(buf)
    end
  end
  vim.api.nvim_set_decoration_provider(ns, {
    on_start = function()
      if next(previews) then
        check_soon()
      end
    end,
    on_win = function(_, win)
      local p = by_win(win)
      if p then
        p.redrawn = true
      end
      return false
    end,
  })
end

return M
