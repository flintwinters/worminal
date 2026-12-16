//! Window-launch reference appended to the one native help, which `worminal` proxies unchanged.
use crate::cli_schema::Window;

pub fn window() -> String {
    format!(
        "\nWindows (need a display; also `worminal`): worminald [OPTIONS] [PROGRAM ARG...]\n{}\n\
        Master commands use the exact SSH endpoint and target this display/workspace.\n\n\
        Ctrl+Shift+T: tab  Ctrl+Shift+N: window  Ctrl+Shift+W: close tab\n\
        Ctrl+Shift+C/V: clipboard  Ctrl+Shift+A: select all history\n\
        Ctrl+Tab / Ctrl+Shift+Tab or Ctrl+scroll: cycle tabs  Alt+1..8: select tab  Alt+9: last tab\n\
        Ctrl+= / Ctrl+-: zoom all windows, saved as font.size  Ctrl+Shift+Home: reset zoom\n\
        Drag a tab to a pane edge: split  Ctrl+Shift+X: gather panes\n\
        Ctrl+Alt/Ctrl+Shift+Arrows: focus pane  Alt+Shift+Arrows: move tab to pane\n\
        Windows reopen with their layout after a crash or close; Ctrl+Shift+Q: close and forget it\n\
        Ctrl+Shift+D: pin tab (or its star)  Ctrl+Shift+B: side panel (`a` adds a server, `r` names)\n\
        Middle click: autoscroll  Shift+middle click: paste selection\n",
        Window::GROUP.reference()
    )
}
