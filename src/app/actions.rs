use super::*;

/// Tudo o que a interface pode pedir ao aplicativo. As telas enfileiram ações e o
/// `TabexApp` as aplica no fim do quadro, evitando conflitos de empréstimo.
#[derive(Debug, Clone)]
pub enum Action {
    Navigate(PathBuf),
    OpenInNewTab(PathBuf),
    OpenInNewGroup(PathBuf),
    OpenInNewWindow(PathBuf),
    Back,
    Forward,
    Up,
    Refresh,

    NewTab,
    CloseTab(usize, usize),
    CloseActiveTab,
    CloseOtherTabs(usize, usize),
    CloseTabsRight(usize, usize),
    DuplicateTab(usize, usize),
    ReopenClosedTab,
    ActivateTab(usize, usize),
    ActivateTabIndex(usize),
    CycleTab(i32),
    CycleGroup(i32),
    MoveTab(isize),
    /// Move a aba (g, t) para o grupo `target` (None = novo grupo) na posição `at`.
    MoveTabTo {
        g: usize,
        t: usize,
        target: Option<usize>,
        at: Option<usize>,
    },

    NewGroup,
    EditGroup(usize),
    EditActiveGroup,
    SetGroupColor(usize, GroupColor),
    ToggleCollapse(usize),
    MoveGroup(usize, isize),
    CloseGroup(usize),
    ActivateGroup(usize),

    NewWindow,
    EditWindow(usize),
    EditActiveWindow,
    SetWindowColor(usize, GroupColor),
    SwitchWindow(usize),
    CycleWindow(i32),
    CloseWindow(usize),
    CloseActiveWindow,
    MoveWindow(usize, isize),
    MoveGroupToWindow {
        g: usize,
        w: usize,
    },
    MoveTabToWindow {
        g: usize,
        t: usize,
        w: usize,
    },
    MoveTabToNewWindow(usize, usize),
    ToggleLockTab(usize, usize),
    ToggleLockActiveTab,
    ToggleLockGroup(usize),
    /// Abre a janela `w` como janela separada do sistema.
    DetachWindow(usize),
    /// Traz a janela (por id) de volta para a janela principal.
    AttachWindow(u64),

    /// Menu de contexto nativo do sistema (Windows) para `paths`, ou da pasta se vazio.
    NativeMenu {
        paths: Vec<PathBuf>,
        folder: PathBuf,
    },
    CheckUpdates {
        manual: bool,
    },
    ShowUpdateDialog,
    InstallUpdate,
    RestartApp,
    ToggleAutoUpdate,

    Open(Vec<PathBuf>),
    OpenSelected,
    Copy,
    Cut,
    Paste,
    Undo,
    Redo,
    PushUndo(UndoEntry),
    RollbackUpdate,
    /// Enfileira uma operação (executa quando a atual terminar).
    Enqueue(QueuedOp),
    /// Cola com política de conflito já decidida.
    PasteWith {
        clip: Clipboard,
        dest: PathBuf,
        policy: ConflictPolicy,
    },
    CancelCurrentOp,
    TogglePauseOp,
    ClearQueue,
    /// Resposta ao erro pendente da operação atual.
    OpDecision(Decision),
    OpenLogFile,
    /// Arquivos soltos de fora (Explorer) na pasta `dest`; `cut` move em vez de copiar.
    DropFiles {
        paths: Vec<PathBuf>,
        dest: PathBuf,
        cut: bool,
    },
    PasteInto(PathBuf),
    Delete {
        permanent: bool,
    },
    Rename,
    NewFolder,
    NewFile,
    SelectAll,
    InvertSelection,
    ClearSelection,
    CopyPath,
    Properties,
    PropertiesOfFolder,
    TogglePin(PathBuf),
    TogglePinCurrent,

    MoveCursor(isize, bool),
    CursorHome(bool),
    CursorEnd(bool),
    TypeAhead(String),

    SetSort(SortKey),
    ToggleColumn(ColumnId),
    SetColumnWidths(Vec<(ColumnId, f32)>),
    /// Extrai o .zip na pasta onde ele está / numa pasta com o nome dele.
    ExtractHere(PathBuf),
    ExtractToFolder(PathBuf),
    /// Extrai os itens selecionados (aba dentro de um .zip) para a pasta do .zip.
    ExtractSelected,
    CompressSelected,
    /// Diálogo "Abrir com" do sistema (Windows).
    OpenWith(PathBuf),
    SetSortAsc(bool),
    SetGroupBy(GroupBy),
    ToggleHidden,
    ToggleTheme,
    ToggleSidebar,
    SetViewIcons(bool),
    TogglePreview,
    ToggleSearchContent,
    ToggleUseIndex,
    FocusAddress,
    FocusSearch,
    ClearSearch,
    ClearFilters,
    Escape,

    ShowShortcuts,
    Toast(String),
}
