//! PowerToys Run: the launcher. The files are PowerToys' own (`PowerToys Run\settings.json` and its
//! `Settings` folder), so both programs share options and history. The window is a process of its own.
pub mod calc;
pub mod community;
#[cfg(windows)]
mod com;
#[cfg(windows)]
mod everything;
#[cfg(windows)]
mod adapters;
#[cfg(windows)]
mod sqlite;
pub mod later;
pub mod matcher;
pub mod network;
pub mod onenote;
pub mod plugins;
pub mod powertoys;
pub mod search;
pub mod terminal;
pub mod timedate;
pub mod units;
pub mod values;
pub mod vscode;
#[cfg(windows)]
pub mod os;
#[cfg(windows)]
pub mod window;
#[cfg(test)]
pub(crate) mod tests;

use crate::app::tr;
use serde_json::{Value, json};

/// Name of the settings folder and of the module.
pub const KEY: &str = "PowerToys Run";
/// PowerToys' events that show the launcher.
pub const EVENT: &str = "PowerToysRunInvokeEvent-30f26ad7-d36d-4c0e-ab02-68bb5ff3c4ab";
pub const HOOK_EVENT: &str = "PowerToysRunCentralizedHookInvokeEvent-30f26ad7-d36d-4c0e-ab02-68bb5ff3c4ab";
pub const FLAG: &str = "--run";

// ---- results ---------------------------------------------------------------

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Icon {
    /// One of PowerToys' plugin pictures (`assets/run`).
    Picture(&'static str),
    /// The icon Windows shows for a path or `shell:` name.
    Shell(String),
    /// A picture on the disk.
    File(String),
    /// The bytes of a picture.
    Png(std::rc::Rc<[u8]>),
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Verb {
    Open,
    Admin,
    OtherUser,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Power {
    Shutdown,
    Restart,
    SignOut,
    Lock,
    Sleep,
    Hibernate,
    Firmware,
    /// Says so when done if true.
    EmptyBin(bool),
}

/// What a result does, as data: only `os::perform` touches the system.
#[derive(Clone, PartialEq, Debug)]
pub enum Action {
    None,
    Open { file: String, args: String, dir: String, verb: Verb, hidden: bool },
    Copy(String),
    /// Replaces the query; the window stays.
    Query(String),
    Switch(isize),
    CloseWindow(isize),
    Kill(u32),
    /// The process and the ones it started.
    KillTree(u32),
    /// Does it and leaves the launcher open.
    KeepOpen(Box<Action>),
    Power(Power),
    /// Asks before doing it.
    Confirm(String, Box<Action>),
    /// Opens the key in Registry Editor.
    Regedit(String),
    /// Sets one of PowerToys' named events, after some milliseconds.
    Signal(&'static str, u64),
    /// Shows the settings on the page of a utility.
    Settings(&'static str),
    /// Shows a page of OneNote.
    OneNote(String),
    /// Starts a packaged application with arguments.
    Activate { aumid: String, args: String },
    /// A command of the Shell plugin, counted in its history.
    Command(String, Box<Action>),
    /// The result `at` of an answer (its number, and whether it is the slow one) of a community plugin, or one of its buttons; -1 is none.
    Community { id: String, answer: (u32, bool), at: usize, button: i32 },
}

impl Action {
    pub fn open(file: impl Into<String>) -> Self {
        Self::run(file, "", Verb::Open)
    }
    pub fn run(file: impl Into<String>, args: impl Into<String>, verb: Verb) -> Self {
        Action::Open { file: file.into(), args: args.into(), dir: String::new(), verb, hidden: false }
    }
}

/// A button on a result, with its accelerator.
#[derive(Clone, Debug)]
pub struct Extra {
    pub glyph: char,
    pub title: std::borrow::Cow<'static, str>,
    /// (virtual key, ctrl, shift)
    pub key: (u16, bool, bool),
    pub action: Action,
}

#[derive(Clone, Debug)]
pub struct Item {
    pub title: String,
    pub sub: String,
    pub icon: Icon,
    pub score: i32,
    pub action: Action,
    pub menu: Vec<Extra>,
    /// Text for the search box when the result is selected; empty means the title.
    pub text: String,
    /// Position in `PLUGINS`, and after them in `Config::others`.
    pub plugin: usize,
    /// Usage does not raise it.
    pub fixed: bool,
    /// The letters of the title that matched, as runs in UTF-16.
    pub marks: Vec<(u32, u32)>,
}

impl Item {
    pub fn new(title: impl Into<String>, sub: impl Into<String>, icon: &'static str, score: i32, action: Action) -> Self {
        Self { title: title.into(), sub: sub.into(), icon: Icon::Picture(icon), score, action, menu: vec![], text: String::new(), plugin: 0, fixed: false, marks: vec![] }
    }
    /// PowerToys' key for the usage history.
    pub fn record_key(&self) -> String {
        format!("{} : {}", self.title, self.sub)
    }
}

// ---- plugins and their settings ---------------------------------------------

pub type Text = (&'static str, &'static str);

pub enum OptKind {
    Switch(bool),
    /// (value saved, text)
    Choice(i64, &'static [(i64, Text)]),
    /// Several lines of text, empty by default.
    Lines,
}

pub struct Opt {
    pub key: &'static str,
    pub label: Text,
    /// Line under the label; empty if none.
    pub desc: Text,
    pub kind: OptKind,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PluginId {
    Program,
    Calculator,
    Folder,
    Shell,
    WindowWalker,
    WebSearch,
    Uri,
    System,
    WindowsSettings,
    TimeDate,
    UnitConverter,
    ValueGenerator,
    Registry,
    Service,
    History,
    PowerToys,
    Terminal,
    Indexer,
    VsCode,
    OneNote,
}

pub struct Spec {
    pub id: PluginId,
    /// PowerToys' plugin id.
    pub guid: &'static str,
    /// PowerToys' `Name`, as written to the file.
    pub file_name: &'static str,
    pub name: Text,
    pub about: Text,
    pub keyword: &'static str,
    /// Whether it is on unless the file says otherwise.
    pub on: bool,
    pub global: bool,
    pub icon: &'static str,
    pub options: &'static [Opt],
}

const fn switch(key: &'static str, default: bool, en: &'static str, es: &'static str) -> Opt {
    Opt { key, label: (en, es), desc: ("", ""), kind: OptKind::Switch(default) }
}

pub const PLUGINS: &[Spec] = &[
    Spec { id: PluginId::Calculator, guid: "CEA0FDFC6D3B4085823D60DC76F28855", file_name: "Calculator", name: ("Calculator", "Calculadora"), about: ("Perform mathematical calculations", "Hacer cálculos matemáticos"), keyword: "=", on: true, global: true, icon: "calculator", options: &[
        switch("InputUseEnglishFormat", false, "Use English (United States) number format for input", "Entrada con formato numérico inglés (EE. UU.)"),
        switch("OutputUseEnglishFormat", false, "Use English (United States) number format for output", "Salida con formato numérico inglés (EE. UU.)"),
        switch("ReplaceInput", true, "Replace query with result on equals sign", "Sustituir la consulta por el resultado al escribir ="),
        Opt { key: "TrigMode", label: ("Trigonometry unit", "Unidad trigonométrica"), desc: ("", ""), kind: OptKind::Choice(0, &[(0, ("Radians", "Radianes")), (1, ("Degrees", "Grados")), (2, ("Gradians", "Gradianes"))]) },
    ] },
    Spec { id: PluginId::Folder, guid: "B4D3B69656E14D44865C8D818EAE47C4", file_name: "Folder", name: ("Folder", "Carpeta"), about: ("Navigate and open folders and files", "Recorrer y abrir carpetas y archivos"), keyword: "", on: true, global: true, icon: "folder", options: &[] },
    Spec { id: PluginId::Program, guid: "791FC278BA414111B8D1886DFE447410", file_name: "Program", name: ("Program", "Programa"), about: ("Search for installed applications", "Buscar aplicaciones instaladas"), keyword: ".", on: true, global: true, icon: "app", options: &[] },
    Spec { id: PluginId::Shell, guid: "D409510CD0D2481F853690A07E6DC426", file_name: "Shell", name: ("Shell", "Comandos"), about: ("Execute command line commands", "Ejecutar comandos"), keyword: ">", on: true, global: false, icon: "shell", options: &[
        Opt { key: "ShellCommandExecution", label: ("Command execution", "Ejecución de comandos"), desc: ("", ""), kind: OptKind::Choice(2, &[(2, ("Find executable and run it", "Buscar el ejecutable y ejecutarlo")), (0, ("Command Prompt", "Símbolo del sistema")), (1, ("PowerShell", "PowerShell")), (6, ("PowerShell 7", "PowerShell 7")), (5, ("Windows Terminal (cmd)", "Terminal de Windows (cmd)")), (3, ("Windows Terminal (PowerShell)", "Terminal de Windows (PowerShell)")), (4, ("Windows Terminal (PowerShell 7)", "Terminal de Windows (PowerShell 7)"))]) },
        switch("LeaveShellOpen", false, "Keep the shell open", "Dejar la consola abierta"),
    ] },
    Spec { id: PluginId::WindowWalker, guid: "F737A9223560B3C6833B5FFB8CDF78E5", file_name: "Window Walker", name: ("Window Walker", "Ventanas abiertas"), about: ("Switch between open windows", "Cambiar entre ventanas abiertas"), keyword: "<", on: true, global: true, icon: "info", options: &[
        switch("ResultsFromVisibleDesktopOnly", false, "Show only results from visible desktop", "Mostrar solo resultados del escritorio visible"),
        switch("SubtitleShowPid", false, "Show process id in the subtitle", "Mostrar el id. de proceso en el subtítulo"),
        Opt { desc: ("Only shown with at least two desktops.", "Solo se muestra si hay al menos dos escritorios."), ..switch("SubtitleShowDesktopName", true, "Show desktop name in the subtitle", "Mostrar el nombre del escritorio en el subtítulo") },
        switch("ConfirmKillProcess", true, "Request confirmation when killing a process", "Pedir confirmación al finalizar un proceso"),
        Opt { desc: ("Be careful: ending a whole process tree can make applications crash.", "Cuidado: finalizar todo un árbol de procesos puede hacer fallar aplicaciones."), ..switch("KillProcessTree", false, "Kill process and its child processes", "Finalizar el proceso y sus procesos secundarios") },
        Opt { desc: ("Does not work while the confirmation above is on.", "No funciona mientras la confirmación anterior esté activada."), ..switch("OpenAfterKillAndClose", false, "Stay open after closing windows and killing processes", "Seguir abierto tras cerrar ventanas y finalizar procesos") },
        switch("HideKillProcessOnElevatedProcesses", false, "Hide \"kill process\" button if additional permissions required", "Ocultar el botón para finalizar si hacen falta más permisos"),
        Opt { desc: ("This message is only shown when searching with a direct activation command.", "Este mensaje solo aparece al buscar con una palabra clave."), ..switch("HideExplorerSettingInfo", false, "Hide Explorer process information", "Ocultar la información del proceso del Explorador") },
    ] },
    Spec { id: PluginId::WebSearch, guid: "9F1B49201C3F4BF781CAAD5CD88EA4DC", file_name: "Web Search", name: ("Web Search", "Búsqueda web"), about: ("Search the web with your default browser", "Buscar en la web con el navegador predeterminado"), keyword: "??", on: true, global: true, icon: "WebSearch", options: &[
        switch("NotGlobalIfUri", false, "Hide in global results if the query is a web address", "Ocultar en los resultados globales si es una dirección web"),
    ] },
    Spec { id: PluginId::Uri, guid: "03276A39D4E9417C8FFD200B0EE5E871", file_name: "Windows Uri Handler", name: ("URI handler", "Direcciones (URI)"), about: ("Open web addresses and URIs", "Abrir direcciones web y URI"), keyword: "//", on: true, global: true, icon: "uri", options: &[] },
    Spec { id: PluginId::System, guid: "CEA08895D2544B019B2E9C5009600DF4", file_name: "System Commands", name: ("System commands", "Comandos del sistema"), about: ("Lock, sleep, restart, shut down and more", "Bloquear, suspender, reiniciar, apagar y más"), keyword: "", on: true, global: true, icon: "lock", options: &[
        switch("ConfirmSystemCommands", false, "Ask before running system commands", "Preguntar antes de ejecutar comandos del sistema"),
        switch("ShowSuccessOnEmptyRB", false, "Show a success message after emptying the Recycle Bin", "Mostrar un mensaje al vaciar la papelera"),
        switch("LocalizeSystemCommands", true, "Use localized system commands instead of English ones", "Usar los comandos del sistema traducidos en vez de en inglés"),
        switch("SeparateResultEmptyRB", false, "Show \"Empty Recycle Bin\" as its own result", "Mostrar \"Vaciar la papelera\" como resultado propio"),
        Opt { desc: ("You then have to type more characters to find them.", "Entonces hay que escribir más caracteres para encontrarlos."), ..switch("ReduceNetworkResultScore", true, "Reduce the priority of IP and MAC results in global searches", "Reducir la prioridad de las direcciones IP y MAC en las búsquedas globales") },
    ] },
    Spec { id: PluginId::WindowsSettings, guid: "5043CECEE6A748679CBE02D27D83747A", file_name: "Windows Settings", name: ("Windows Settings", "Configuración de Windows"), about: ("Search Windows settings pages", "Buscar páginas de configuración de Windows"), keyword: "$", on: true, global: false, icon: "WindowsSettings", options: &[] },
    Spec { id: PluginId::TimeDate, guid: "5D69806A5A474115821C3E4C56B9C793", file_name: "Time and date", name: ("Time and date", "Fecha y hora"), about: ("Time, date and time stamps in many formats", "Hora, fecha y marcas de tiempo en muchos formatos"), keyword: ")", on: true, global: true, icon: "timeDate", options: &[
        switch("OnlyDateTimeNowGlobal", true, "Only \"now\" results in global searches", "Solo resultados de \"ahora\" en las búsquedas globales"),
        switch("TimeWithSeconds", false, "Show time with seconds", "Mostrar la hora con segundos"),
        switch("DateWithWeekday", false, "Show date with weekday", "Mostrar la fecha con el día de la semana"),
        switch("HideNumberMessageOnGlobalQuery", false, "Hide 'Invalid number input' error message on global queries", "Ocultar el error de número no válido en las búsquedas globales"),
        Opt { key: "CalendarFirstWeekRule", label: ("First week of the year", "Primera semana del año"), desc: ("Calendar rule for the first week of the year.", "Regla del calendario para la primera semana del año."), kind: OptKind::Choice(-1, &[(-1, ("Use system setting", "Usar la del sistema")), (0, ("First day of year", "La del primer día del año")), (1, ("First full week", "La primera semana completa")), (2, ("First four day week", "La primera semana de cuatro días"))]) },
        Opt { key: "FirstDayOfWeek", label: ("First day of the week", "Primer día de la semana"), desc: ("", ""), kind: OptKind::Choice(-1, &[(-1, ("Use system setting", "Usar la del sistema")), (0, ("Sunday", "Domingo")), (1, ("Monday", "Lunes")), (2, ("Tuesday", "Martes")), (3, ("Wednesday", "Miércoles")), (4, ("Thursday", "Jueves")), (5, ("Friday", "Viernes")), (6, ("Saturday", "Sábado"))]) },
        Opt { key: "CustomFormats", label: ("Custom formats", "Formatos personalizados"), desc: ("One name=format per line, with date format strings and DOW, DIM, WOM, WOY, EAB, WFT, UXT, UMS, OAD, EXC, EXF. Start with UTC: for universal time.", "Un nombre=formato por línea, con cadenas de formato de fecha y DOW, DIM, WOM, WOY, EAB, WFT, UXT, UMS, OAD, EXC, EXF. Empiece por UTC: para la hora universal."), kind: OptKind::Lines },
    ] },
    Spec { id: PluginId::UnitConverter, guid: "aa0ee9daff654fb7be452c2d77c471b9", file_name: "Unit Converter", name: ("Unit Converter", "Conversor de unidades"), about: ("Convert units, such as \"10 ft in m\"", "Convertir unidades, como \"10 ft in m\""), keyword: "%%", on: true, global: false, icon: "unitconverter", options: &[] },
    Spec { id: PluginId::ValueGenerator, guid: "a26b1bb4dbd911edafa10242ac120002", file_name: "ValueGenerator", name: ("Value Generator", "Generador de valores"), about: ("Calculate hashes and generate values", "Calcular hashes y generar valores"), keyword: "#", on: true, global: false, icon: "ValueGenerator", options: &[] },
    Spec { id: PluginId::Registry, guid: "303417D927BF4C97BCFFC78A123BE0C8", file_name: "Registry", name: ("Registry", "Registro"), about: ("Browse the Windows registry", "Recorrer el registro de Windows"), keyword: ":", on: true, global: false, icon: "reg", options: &[] },
    Spec { id: PluginId::Service, guid: "11A6C36E4E91439CA69F702CBD364EF7", file_name: "Service", name: ("Service", "Servicios"), about: ("Start, stop and restart Windows services", "Iniciar, detener y reiniciar servicios de Windows"), keyword: "!", on: true, global: false, icon: "service", options: &[] },
    Spec { id: PluginId::History, guid: "C88512156BB74580AADF7252E130BA8D", file_name: "History", name: ("History", "Historial"), about: ("Show previously used results", "Mostrar resultados usados antes"), keyword: "!!", on: true, global: false, icon: "history", options: &[] },
    Spec { id: PluginId::PowerToys, guid: "29DD65DB28C84A37BDEF1D2B43DA368B", file_name: "PowerToys", name: ("PowerToys", "PowerToys"), about: ("Open PowerToys utilities and their settings", "Abrir las utilidades de PowerToys y su configuración"), keyword: "@", on: true, global: true, icon: "PowerToys", options: &[] },
    Spec { id: PluginId::Terminal, guid: "F59BA85006B14389A72A0EA756695F1D", file_name: "Windows Terminal", name: ("Windows Terminal", "Terminal de Windows"), about: ("Open Windows Terminal profiles", "Abrir perfiles de Terminal de Windows"), keyword: "_", on: false, global: true, icon: "WindowsTerminal", options: &[
        switch("OpenNewTab", false, "Open profiles in a new tab", "Abrir los perfiles en una pestaña nueva"),
        Opt { desc: ("Open profiles in the Windows Terminal quake window", "Abrir los perfiles en la ventana desplegable (quake) de Terminal"), ..switch("OpenQuake", false, "Open profiles in the quake window", "Abrir los perfiles en la ventana desplegable") },
        switch("ShowHiddenProfiles", false, "Show hidden profiles", "Mostrar perfiles ocultos"),
    ] },
    Spec { id: PluginId::Indexer, guid: "2140FC9819AD43A3A616E2735815C27C", file_name: "Windows Indexer", name: ("Windows Search", "Búsqueda de Windows"), about: ("Search files and folders", "Buscar archivos y carpetas"), keyword: "?", on: true, global: true, icon: "indexer", options: &[
        Opt { desc: ("The results come from Everything, by voidtools, while it is open. Otherwise, from Windows' index.", "Los resultados son de Everything, de voidtools, mientras esté abierto. Si no, del índice de Windows."), ..switch("UseEverything", true, "Search with Everything", "Buscar con Everything") },
        switch("DisableDriveDetectionWarning", false, "Disable non-indexed files warning", "Desactivar el aviso de archivos sin indexar"),
        Opt { key: "ExcludedPatterns", label: ("Excluded patterns", "Patrones excluidos"), desc: ("Files and folders matching a pattern are not shown. Add one pattern per line.", "No se muestran los archivos y carpetas que coincidan con un patrón. Un patrón por línea."), kind: OptKind::Lines },
    ] },
    Spec { id: PluginId::VsCode, guid: "525995402BEF4A8CA860D92F6D108092", file_name: "VS Code Workspaces", name: ("VS Code Workspaces", "Áreas de trabajo de VS Code"), about: ("Open folders, workspaces and remote machines used in VS Code", "Abrir carpetas, áreas de trabajo y equipos remotos usados en VS Code"), keyword: "{", on: false, global: false, icon: "code", options: &[] },
    Spec { id: PluginId::OneNote, guid: "0778F0C264114FEC8A3DF59447CF0A74", file_name: "OneNote", name: ("OneNote", "OneNote"), about: ("Search your OneNote notebooks (needs the desktop app)", "Buscar en los blocs de notas de OneNote (requiere la aplicación de escritorio)"), keyword: "o:", on: false, global: true, icon: "oneNote", options: &[] },
];

pub fn text(t: Text) -> &'static str {
    tr(t.0, t.1)
}

pub struct PluginCfg {
    pub on: bool,
    pub keyword: String,
    pub global: bool,
    pub boost: i32,
    options: Value,
}

impl PluginCfg {
    /// The entry of a plugin, and what counts where it says nothing.
    fn read(entry: Option<&Value>, on: bool, keyword: &str, global: bool) -> Self {
        let e = entry.unwrap_or(&Value::Null);
        PluginCfg {
            on: !e["Disabled"].as_bool().unwrap_or(!on),
            keyword: e["ActionKeyword"].as_str().unwrap_or(keyword).to_string(),
            global: e["IsGlobal"].as_bool().unwrap_or(global),
            boost: e["WeightBoost"].as_i64().unwrap_or(0).clamp(-1_000_000, 1_000_000) as i32,
            options: e["AdditionalOptions"].clone(),
        }
    }
    /// The options as the file has them.
    pub fn options(&self) -> &[Value] {
        self.options.as_array().map_or(&[], |a| a)
    }
    fn option(&self, key: &str) -> &Value {
        self.options.as_array().and_then(|a| a.iter().find(|o| o["Key"] == key)).unwrap_or(&Value::Null)
    }
    pub fn flag(&self, spec: &Spec, key: &str) -> bool {
        let default = spec.options.iter().any(|o| o.key == key && matches!(o.kind, OptKind::Switch(true)));
        self.option(key)["Value"].as_bool().unwrap_or(default)
    }
    /// The lines of a text option, empty ones left out.
    pub fn lines(&self, key: &str) -> Vec<String> {
        self.option(key)["TextValue"].as_str().unwrap_or("").split(['\r', '\n']).map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect()
    }
    pub fn choice(&self, spec: &Spec, key: &str) -> i64 {
        let default = spec.options.iter().find_map(|o| match o.kind {
            OptKind::Choice(d, _) if o.key == key => Some(d),
            _ => None,
        });
        self.option(key)["ComboBoxValue"].as_i64().or(default).unwrap_or(0)
    }
}

pub struct Config {
    pub max_results: usize,
    pub clear_on_launch: bool,
    pub tab_buttons: bool,
    /// 0 system, 1 light, 2 dark.
    pub theme: i64,
    /// 0 pointer's screen, 1 primary, 2 the one with the focus.
    pub position: i64,
    /// 0 all, 1 non-global, 2 none.
    pub overview: i64,
    pub font: f32,
    pub click_weight: i32,
    /// "Input smoothing": milliseconds of rest in typing before the quick plugins answer, and then
    /// before the ones that work on a thread. None searches at once.
    pub delay: Option<(u32, u32)>,
    pub pinyin: bool,
    pub thumbnails: bool,
    /// In the order of `PLUGINS`, and then of `others`.
    pub plugins: Vec<PluginCfg>,
    /// Those that others make.
    pub others: Vec<community::Outside>,
}

/// The `plugins` entry of a plugin, by id or else by name, as PowerToys matches them.
pub fn entry<'a>(doc: &'a Value, spec: &Spec) -> Option<&'a Value> {
    let all = doc["plugins"].as_array()?;
    let same = |p: &&Value, key: &str, want: &str| p[key].as_str().is_some_and(|v| v.eq_ignore_ascii_case(want));
    all.iter().find(|p| same(p, "Id", spec.guid)).or_else(|| all.iter().find(|p| same(p, "Name", spec.file_name)))
}

impl Config {
    pub fn read(doc: &Value) -> Config {
        Self::with(doc, vec![])
    }
    /// The settings with the plugins found in the folder.
    pub fn with(doc: &Value, others: Vec<community::Outside>) -> Config {
        let p = crate::settings::Props(doc);
        let int = |k: &str, d: i32, r: std::ops::RangeInclusive<i32>| p.int(k, d, r);
        Config {
            max_results: int("maximum_number_of_results", 4, 1..=20) as usize,
            clear_on_launch: p.bool("clear_input_on_launch", false),
            tab_buttons: p.bool("tab_selects_context_buttons", true),
            theme: int("theme", 0, 0..=6) as i64,
            position: int("startupPosition", 0, 0..=2) as i64,
            overview: int("show_plugins_overview", 0, 0..=2) as i64,
            font: int("title_fontsize", 16, 10..=28) as f32,
            click_weight: if p.bool("search_query_tuning_enabled", false) { int("search_clicked_item_weight", 5, 0..=1000) } else { 5 },
            delay: p.bool("search_query_results_with_delay", true).then(|| (int("search_input_delay_fast", 50, 0..=500) as u32, int("search_input_delay", 150, 0..=1000) as u32)),
            pinyin: p.bool("use_pinyin", false),
            thumbnails: p.bool("generate_thumbnails_from_files", true),
            plugins: PLUGINS
                .iter()
                .map(|spec| PluginCfg::read(entry(doc, spec), spec.on, spec.keyword, spec.global))
                .chain(others.iter().map(|p| PluginCfg::read(community::entry(doc, p), p.on, &p.keyword, p.global)))
                .collect(),
            others,
        }
    }
    /// The community plugin at that place.
    pub fn other(&self, plugin: usize) -> Option<&community::Outside> {
        plugin.checked_sub(PLUGINS.len()).and_then(|i| self.others.get(i))
    }
    pub fn name(&self, plugin: usize) -> &str {
        self.other(plugin).map_or_else(|| text(PLUGINS[plugin].name), |p| &p.name)
    }
    fn guid(&self, plugin: usize) -> &str {
        self.other(plugin).map_or_else(|| PLUGINS[plugin].guid, |p| &p.id)
    }
}

/// A new option as PowerToys writes it.
pub fn default_option(o: &Opt) -> Value {
    let mut v = json!({"Key": o.key, "DisplayLabel": o.label.0, "PluginOptionType": 0, "Value": false, "ComboBoxValue": 0, "NumberValue": 0.0});
    match o.kind {
        OptKind::Switch(d) => v["Value"] = json!(d),
        OptKind::Lines => {
            v["PluginOptionType"] = json!(4);
            v["TextValue"] = json!("");
        }
        OptKind::Choice(d, items) => {
            v["PluginOptionType"] = json!(1);
            v["ComboBoxValue"] = json!(d);
            v["ComboBoxItems"] = items.iter().map(|i| json!({"Key": i.1.0, "Value": i.0.to_string()})).collect();
        }
    }
    v
}

/// Adds the plugins and options the file does not have yet, keeping everything else.
pub fn complete(doc: &mut Value) {
    if doc["name"].is_null() {
        doc["name"] = json!(KEY);
        doc["version"] = json!("1.0");
    }
    if !doc["properties"].is_object() {
        doc["properties"] = json!({});
    }
    if !doc["plugins"].is_array() {
        doc["plugins"] = json!([]);
    }
    for spec in PLUGINS {
        if entry(doc, spec).is_none() {
            let options: Vec<Value> = spec.options.iter().map(default_option).collect();
            let new = json!({"Id": spec.guid, "Name": spec.file_name, "Description": spec.about.0, "Disabled": !spec.on, "IsGlobal": spec.global, "ActionKeyword": spec.keyword, "WeightBoost": 0, "AdditionalOptions": options});
            doc["plugins"].as_array_mut().unwrap().push(new);
        }
    }
}

// ---- queries ----------------------------------------------------------------

#[derive(Clone, PartialEq, Debug)]
pub struct Query {
    pub raw: String,
    /// The action keyword used; empty in a global search.
    pub keyword: String,
    pub search: String,
}

/// Which plugins answer, as PowerToys' `QueryBuilder`: those with the longest action keyword that
/// starts the text, or else the global ones.
pub fn route(text: &str, cfg: &Config) -> Vec<(usize, Query)> {
    let text = text.trim();
    let query = |keyword: &str| Query { raw: text.into(), keyword: keyword.into(), search: text[keyword.len()..].trim().into() };
    let keyed = |p: &PluginCfg| p.on && !p.keyword.trim().is_empty() && text.starts_with(&p.keyword);
    let longest = cfg.plugins.iter().filter(|p| keyed(p)).map(|p| p.keyword.len()).max();
    cfg.plugins
        .iter()
        .enumerate()
        .filter_map(|(i, p)| match longest {
            Some(n) => (keyed(p) && p.keyword.len() == n).then(|| (i, query(&p.keyword))),
            None => (p.on && p.global && !text.is_empty()).then(|| (i, query(""))),
        })
        .collect()
}

/// Order of the results: score, the plugin's boost and how often each was chosen. History entries
/// that repeat another result are left out.
pub fn rank(mut items: Vec<Item>, cfg: &Config, used: &Value) -> Vec<Item> {
    for it in &mut items {
        let count = used["Records"][it.record_key()]["SelectedCount"].as_i64().unwrap_or(0).clamp(0, 1_000_000) as i32;
        let boost = cfg.plugins[it.plugin].boost;
        it.score = it.score.saturating_add(boost).saturating_add(if it.fixed { 0 } else { count.saturating_mul(cfg.click_weight) });
    }
    items.sort_by_key(|it| std::cmp::Reverse(it.score));
    let history = |it: &Item| PLUGINS.get(it.plugin).is_some_and(|p| p.id == PluginId::History);
    let others: Vec<String> = items.iter().filter(|i| !history(i)).map(Item::record_key).collect();
    items.retain(|i| !history(i) || !others.contains(&i.record_key()));
    items
}

/// Counts a chosen result in `UserSelectedRecord.json`.
pub fn record(used: &mut Value, item: &Item, cfg: &Config, search: &str, now: &str) {
    if !used["Records"].is_object() {
        used["Records"] = json!({});
    }
    let r = &mut used["Records"][item.record_key()];
    if r.is_null() {
        *r = json!({"SelectedCount": 0, "Search": "", "Score": 0, "PluginID": cfg.guid(item.plugin), "IconPath": ""});
    }
    r["SelectedCount"] = json!(r["SelectedCount"].as_i64().unwrap_or(0) + 1);
    r["LastSelected"] = json!(now);
    r["Title"] = json!(item.title);
    r["SubTitle"] = json!(item.sub);
    if !search.is_empty() {
        r["Search"] = json!(search);
    }
}

/// Everything the query gives. `host` is where the system is asked.
pub fn run_query(text: &str, cfg: &Config, host: &dyn plugins::Host, used: &Value) -> Vec<Item> {
    matcher::set_pinyin(cfg.pinyin);
    let mut all = vec![];
    for (i, q) in route(text, cfg) {
        if q.keyword.is_empty() && q.search.is_empty() {
            continue;
        }
        let mut found = match cfg.other(i) {
            Some(p) => host.community(p, &q),
            None if PLUGINS[i].id == PluginId::History => history(&q, cfg, host, used),
            None => plugins::query(&PLUGINS[i], &cfg.plugins[i], &q, host),
        };
        for it in &mut found {
            if it.text.is_empty() {
                it.text = it.title.clone();
            }
            if !q.keyword.is_empty() {
                it.text = format!("{} {}", q.keyword, it.text);
            }
            it.plugin = i;
            if let Some(spec) = PLUGINS.get(i) {
                it.marks = marks(spec, &q.search, &it.title);
            }
        }
        all.append(&mut found);
    }
    rank(all, cfg, used)
}

/// Why a title was found. Titles worked out from the query have nothing to point at.
fn marks(spec: &Spec, search: &str, title: &str) -> Vec<(u32, u32)> {
    use PluginId::*;
    let search = match spec.id {
        Calculator | TimeDate | UnitConverter | ValueGenerator | WebSearch | Uri | Shell => return vec![],
        Program => plugins::arguments(search).0,
        _ => search,
    };
    matcher::search(search, title).map_or(vec![], |m| matcher::runs(title, &m.at))
}

/// The History plugin asks each plugin again for what was chosen.
fn history(q: &Query, cfg: &Config, host: &dyn plugins::Host, used: &Value) -> Vec<Item> {
    let Some(records) = used["Records"].as_object() else { return vec![] };
    let mut records: Vec<(&String, &Value)> = records.iter().collect();
    records.sort_by(|a, b| b.1["LastSelected"].as_str().cmp(&a.1["LastSelected"].as_str()));
    let mut out = vec![];
    for (_, r) in records {
        if out.len() >= 30 {
            break;
        }
        let word = |k: &str| r[k].as_str().unwrap_or("");
        let Some(i) = PLUGINS.iter().position(|p| p.id != PluginId::History && p.guid == word("PluginID")) else { continue };
        let found = |s: &str| q.search.is_empty() || matcher::score(&q.search, s) > 0;
        if !cfg.plugins[i].on || !(found(word("Title")) || found(word("SubTitle"))) {
            continue;
        }
        let again = Query { raw: word("Search").into(), keyword: String::new(), search: word("Search").into() };
        let item = plugins::query(&PLUGINS[i], &cfg.plugins[i], &again, host).into_iter().find(|it| it.title == word("Title") && it.sub == word("SubTitle"));
        if let Some(mut item) = item {
            item.score = 1000 - out.len() as i32;
            item.fixed = true;
            out.push(item);
        }
    }
    out
}
