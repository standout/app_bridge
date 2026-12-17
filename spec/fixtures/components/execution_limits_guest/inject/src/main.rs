//! Adds a looping core-module start function to the first module of a component.
//!
//! `AppBridge::App.new` instantiates that module. A start function runs there,
//! before any export is called.

use std::env;
use std::fs;
use std::process::ExitCode;

use wasm_encoder::reencode::{Reencode, ReencodeComponent};
use wasm_encoder::{BlockType, CodeSection, Function, FunctionSection, Instruction, Module, StartSection, TypeSection};
use wasmparser::Parser;

struct Inject {
    injecting: bool,
    done: bool,
    spin_type: u32,
    import_funcs: u32,
    start_index: u32,
    start_inserted: bool,
    ever_inserted: bool,
}

impl Inject {
    fn new() -> Self {
        Self {
            injecting: false,
            done: false,
            spin_type: 0,
            import_funcs: 0,
            start_index: 0,
            start_inserted: false,
            ever_inserted: false,
        }
    }
}

impl Reencode for Inject {
    type Error = std::convert::Infallible;

    fn parse_type_section(
        &mut self,
        types: &mut TypeSection,
        section: wasmparser::TypeSectionReader<'_>,
    ) -> Result<(), wasm_encoder::reencode::Error<Self::Error>> {
        wasm_encoder::reencode::utils::parse_type_section(self, types, section)?;
        if self.injecting {
            self.spin_type = types.len();
            types.ty().function([], []);
        }
        Ok(())
    }

    fn parse_import(
        &mut self,
        imports: &mut wasm_encoder::ImportSection,
        import: wasmparser::Import<'_>,
    ) -> Result<(), wasm_encoder::reencode::Error<Self::Error>> {
        if self.injecting && matches!(import.ty, wasmparser::TypeRef::Func(_)) {
            self.import_funcs += 1;
        }
        wasm_encoder::reencode::utils::parse_import(self, imports, import)
    }

    fn parse_function_section(
        &mut self,
        functions: &mut FunctionSection,
        section: wasmparser::FunctionSectionReader<'_>,
    ) -> Result<(), wasm_encoder::reencode::Error<Self::Error>> {
        wasm_encoder::reencode::utils::parse_function_section(self, functions, section)?;
        if self.injecting {
            self.start_index = self.import_funcs + functions.len();
            functions.function(self.spin_type);
        }
        Ok(())
    }

    fn parse_code_section(
        &mut self,
        code: &mut CodeSection,
        section: wasmparser::CodeSectionReader<'_>,
    ) -> Result<(), wasm_encoder::reencode::Error<Self::Error>> {
        wasm_encoder::reencode::utils::parse_code_section(self, code, section)?;
        if self.injecting {
            let mut body = Function::new(std::iter::empty::<(u32, wasm_encoder::ValType)>());
            body.instruction(&Instruction::Loop(BlockType::Empty));
            body.instruction(&Instruction::Br(0));
            body.instruction(&Instruction::End);
            body.instruction(&Instruction::End);
            code.function(&body);
        }
        Ok(())
    }

    fn intersperse_section_hook(
        &mut self,
        module: &mut Module,
        _after: Option<wasm_encoder::SectionId>,
        before: Option<wasm_encoder::SectionId>,
    ) -> Result<(), wasm_encoder::reencode::Error<Self::Error>> {
        if self.injecting && !self.start_inserted {
            match before {
                Some(
                    wasm_encoder::SectionId::Element
                    | wasm_encoder::SectionId::DataCount
                    | wasm_encoder::SectionId::Code,
                ) => {
                    module.section(&StartSection {
                        function_index: self.start_index,
                    });
                    self.start_inserted = true;
                    self.ever_inserted = true;
                }
                _ => {}
            }
        }
        Ok(())
    }
}

impl ReencodeComponent for Inject {
    fn parse_component_submodule(
        &mut self,
        component: &mut wasm_encoder::Component,
        parser: Parser,
        module: &[u8],
    ) -> Result<(), wasm_encoder::reencode::Error<Self::Error>> {
        self.injecting = !self.done;
        self.import_funcs = 0;
        self.start_inserted = false;
        let result = wasm_encoder::reencode::component_utils::parse_component_submodule(
            self, component, parser, module,
        );
        if self.injecting {
            self.done = true;
        }
        self.injecting = false;
        result
    }
}

fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    let input = match args.next() {
        Some(path) => path,
        None => {
            eprintln!("usage: inject_start <input.wasm> <output.wasm>");
            return ExitCode::from(2);
        }
    };
    let output = match args.next() {
        Some(path) => path,
        None => {
            eprintln!("usage: inject_start <input.wasm> <output.wasm>");
            return ExitCode::from(2);
        }
    };

    let bytes = match fs::read(&input) {
        Ok(bytes) => bytes,
        Err(error) => {
            eprintln!("read {input}: {error}");
            return ExitCode::from(1);
        }
    };

    let mut inject = Inject::new();
    let mut component = wasm_encoder::Component::new();
    let parser = Parser::new(0);
    if let Err(error) = wasm_encoder::reencode::component_utils::parse_component(
        &mut inject,
        &mut component,
        parser,
        &bytes,
        &bytes,
    ) {
        eprintln!("reencode: {error}");
        return ExitCode::from(1);
    }
    if !inject.done || !inject.ever_inserted {
        eprintln!("component had no core module to attach a start function to");
        return ExitCode::from(1);
    }

    if let Err(error) = fs::write(&output, component.finish()) {
        eprintln!("write {output}: {error}");
        return ExitCode::from(1);
    }
    ExitCode::SUCCESS
}
