//! The File Explorer add-ons: what `explorer/` implements and `file_explorer` registers. Both
//! crates are built from this file. The CLSIDs are ours, not PowerToys'.

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum What { Svg, Markdown, Code, Pdf, Gcode, Bgcode, Qoi, Stl }

pub struct Handler {
    pub what: What,
    /// A thumbnail provider; otherwise a preview handler.
    pub thumbnail: bool,
    pub clsid: u128,
    pub name: &'static str,
    /// The switch in PowerToys' "File Explorer" settings, and its default.
    pub setting: &'static str,
    pub default_on: bool,
    /// PowerToys' policy, after "ConfigureEnabledUtilityFileExplorer".
    pub policy: &'static str,
    /// Separated by spaces, as PowerToys registers them.
    pub extensions: &'static str,
}

const MARKDOWN: &str = ".md .markdown .mdown .mkdn .mkd .mdwn .mdtxt .mdtext";
/// The languages of PowerToys' Monaco, without those that have a handler of their own.
const CODE: &str = ".txt .abap .cls .azcli .bat .cmd .bicep .mligo .clj .cljs .cljc .edn .coffee .c .h .cpp .cc .cxx .hpp .hh .hxx .cs .csx .cake .csp .css .cypher .cyp .dart .dockerfile .ecl .ex .exs .flow .fs .fsi .ml .mli .fsx .fsscript .ftl .ftlh .ftlx .go .graphql .gql .handlebars .hbs .tf .tfvars .hcl .html .htm .shtml .xhtml .mdoc .jsp .asp .aspx .jshtm .ini .properties .gitconfig .java .jav .js .es6 .jsx .mjs .cjs .jl .kt .kts .less .lex .lua .liquid .html.liquid .m3 .i3 .mg .ig .mdx .s .dax .msdax .m .pas .p .pp .ligo .pl .pm .php .php4 .php5 .phtml .ctp .pla .dats .sats .hats .pq .pqm .ps1 .psm1 .psd1 .proto .jade .pug .py .rpy .pyw .cpy .gyp .gypi .qs .r .rhistory .rmd .rprofile .rt .cshtml .redis .rst .rb .rbx .rjs .gemspec .rs .rlib .sb .scala .sc .sbt .scm .ss .sch .rkt .scss .sh .bash .sol .aes .rq .sql .st .iecst .iecplc .lc3lib .TcPOU .TcDUT .TcGVL .TcIO .swift .sv .svh .v .vh .tcl .twig .ts .tsx .cts .mts .tsp .vb .wgsl .xml .xsd .dtd .ascx .csproj .config .props .targets .wxi .wxl .wxs .xaml .opf .xslt .xsl .yaml .yml .json .bowerrc .jshintrc .jscsrc .eslintrc .babelrc .har .ino .pde .wsdl .projitems .fsproj .shproj .vcxproj .vbproj .resx .resw .sln .log .vsconfig .env .ahk .ion .razor .vbs .inf .gitattributes .editorconfig .ksh .zsh .bsh .uplugin .uproject .reg .gitignore .srt";

macro_rules! handler {
    ($what:ident, $thumbnail:literal, $n:literal, $name:literal, $setting:literal, $policy:literal, $ext:expr, $on:literal) => {
        Handler { what: What::$what, thumbnail: $thumbnail, clsid: 0x8d3f6a20_51c4_4f7e_9b0a_c2e94d7a1b00 + $n, name: $name, setting: $setting, default_on: $on, policy: $policy, extensions: $ext }
    };
}

pub const HANDLERS: [Handler; 13] = [
    handler!(Svg, false, 1, "SVG Preview Handler", "svg-previewer-toggle-setting", "SVGPreview", ".svg", true),
    handler!(Markdown, false, 2, "Markdown Preview Handler", "md-previewer-toggle-setting", "MarkdownPreview", MARKDOWN, true),
    handler!(Code, false, 3, "Source Code Preview Handler", "monaco-previewer-toggle-setting", "MonacoPreview", CODE, true),
    handler!(Pdf, false, 4, "PDF Preview Handler", "pdf-previewer-toggle-setting", "PDFPreview", ".pdf", false),
    handler!(Gcode, false, 5, "G-code Preview Handler", "gcode-previewer-toggle-setting", "GcodePreview", ".gcode", true),
    handler!(Bgcode, false, 6, "Binary G-code Preview Handler", "bgcode-previewer-toggle-setting", "BgcodePreview", ".bgcode", true),
    handler!(Qoi, false, 7, "QOI Preview Handler", "qoi-previewer-toggle-setting", "QOIPreview", ".qoi", true),
    handler!(Svg, true, 8, "SVG Thumbnail Provider", "svg-thumbnail-toggle-setting", "SVGThumbnails", ".svg", true),
    handler!(Pdf, true, 9, "PDF Thumbnail Provider", "pdf-thumbnail-toggle-setting", "PDFThumbnails", ".pdf", false),
    handler!(Gcode, true, 10, "G-code Thumbnail Provider", "gcode-thumbnail-toggle-setting", "GcodeThumbnails", ".gcode", true),
    handler!(Bgcode, true, 11, "Binary G-code Thumbnail Provider", "bgcode-thumbnail-toggle-setting", "BgcodeThumbnails", ".bgcode", true),
    handler!(Stl, true, 12, "STL Thumbnail Provider", "stl-thumbnail-toggle-setting", "STLThumbnails", ".stl", true),
    handler!(Qoi, true, 13, "QOI Thumbnail Provider", "qoi-thumbnail-toggle-setting", "QOIThumbnails", ".qoi", true),
];
