use anyhow::{anyhow, bail, Context, Result};
use clap::Parser;
use std::fs;
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "fig2json")]
#[command(version, about = "Convert Figma .fig files to JSON")]
#[command(long_about = "Convert Figma .fig files to JSON\n\n\
    JSON output is pretty-printed by default with indentation.\n\n\
    For regular .fig files:\n  \
    fig2json input.fig [-o output.json] [--compact] [-v]\n\n\
    For ZIP files (extracts all and converts all .fig files inside):\n  \
    fig2json input.zip extract-dir [--compact] [-v]")]
struct Cli {
    /// Input .fig or .zip file path
    input: PathBuf,

    /// Directory to extract ZIP contents (required for ZIP files, converts all .fig files found)
    extract_dir: Option<PathBuf>,

    /// Output JSON file path (default: stdout) - Cannot be used with extract_dir
    #[arg(short, long)]
    output: Option<PathBuf>,

    /// Compact JSON output (default is pretty-printed with indentation)
    #[arg(long)]
    compact: bool,

    /// Verbose output for debugging
    #[arg(short, long)]
    verbose: bool,

    /// Generate both transformed .json and raw .raw.json files (without transformations)
    #[arg(long)]
    raw: bool,

    /// Streaming complete unpack into an index bundle directory
    /// (second argument = output dir). Stage-1 redo path: no whole-tree
    /// conversion, nothing dropped.
    #[arg(long)]
    unpack: bool,

    /// Emit platform JSON (stage 3) into <outdir>/platforms/. Input may be
    /// a .fig file (unpacked to outdir first) or an existing index bundle
    /// directory. Second argument = output dir.
    #[arg(long)]
    emit: bool,

    /// Comma-separated platforms for --emit
    /// (web,android-xml,compose,ios,cmp-kmp,desktop; default: all)
    #[arg(long)]
    platforms: Option<String>,

    /// fig px -> platform unit multiplier for --emit
    #[arg(long, default_value_t = 1.0)]
    scale: f64,

    /// px per rem for the web platform in --emit
    #[arg(long, default_value_t = 16.0)]
    rem_base: f64,

    /// With --emit: actually drop exclusion-candidate subtrees
    /// (default: keep them, marked with candidate reasons)
    #[arg(long)]
    exclude_candidates: bool,

    /// Generate code (stage 4): Compose Kotlin / Android XML / HTML-CSS
    /// per top-level frame, plus vector + image assets. Input may be a
    /// .fig file or an existing index bundle directory.
    /// Second argument = output dir.
    #[arg(long)]
    codegen: bool,

    /// With --codegen: only this frame (id like 12:34 or exact name)
    #[arg(long)]
    frame: Option<String>,
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    if cli.verbose {
        eprintln!("Reading input file: {}", cli.input.display());
    }

    if cli.codegen {
        let out_dir = cli.extract_dir.as_ref()
            .ok_or_else(|| anyhow!("--codegen requires an output directory as second argument"))?;
        let bundle_dir = if cli.input.is_dir() {
            cli.input.clone()
        } else {
            let bundle = out_dir.join("bundle");
            let report = fig2json::unpack::unpack(&cli.input, &bundle)?;
            eprintln!("unpacked: {} nodes -> {}", report.nodes, bundle.display());
            bundle
        };
        let mut opts = fig2json::codegen::CodegenOptions {
            frame: cli.frame.clone(),
            ..Default::default()
        };
        if let Some(list) = &cli.platforms {
            opts.platforms = list.split(',').map(|s| s.trim().to_string()).collect();
        }
        let report = fig2json::codegen::codegen(&bundle_dir, out_dir, &opts)?;
        eprintln!(
            "codegen: {} frames, {} files, vectors {}/{} decoded ({} unique), {} images, {} downgrade notes",
            report.frames, report.files.len(), report.vectors_decoded,
            report.vectors_total, report.vectors_unique, report.images_copied,
            report.downgrades
        );
        return Ok(());
    }

    if cli.emit {
        let out_dir = cli.extract_dir.as_ref()
            .ok_or_else(|| anyhow!("--emit requires an output directory as second argument"))?;
        let bundle_dir = if cli.input.is_dir() {
            cli.input.clone()
        } else {
            let report = fig2json::unpack::unpack(&cli.input, out_dir)?;
            eprintln!("unpacked: {} nodes -> {}", report.nodes, out_dir.display());
            out_dir.clone()
        };
        let mut opts = fig2json::emit::EmitOptions {
            scale: cli.scale,
            rem_base: cli.rem_base,
            exclude_candidates: cli.exclude_candidates,
            ..Default::default()
        };
        if let Some(list) = &cli.platforms {
            opts.platforms = list
                .split(',')
                .map(fig2json::emit::Platform::parse)
                .collect::<Result<Vec<_>>>()?;
        }
        let report = fig2json::emit::emit(&bundle_dir, out_dir, &opts)?;
        eprintln!(
            "emitted: {}/{} nodes ({} excluded), {} tokens",
            report.nodes_out, report.nodes_in, report.excluded, report.tokens
        );
        for (name, path, bytes) in &report.files {
            eprintln!("  {}: {} bytes -> {}", name, bytes, path.display());
        }
        return Ok(());
    }

    if cli.unpack {
        let out_dir = cli.extract_dir.as_ref()
            .ok_or_else(|| anyhow!("--unpack requires an output directory as second argument"))?;
        let report = fig2json::unpack::unpack(&cli.input, out_dir)?;
        eprintln!(
            "unpacked: {} nodes, {} blobs, {} images -> {}",
            report.nodes, report.blobs, report.images, out_dir.display()
        );
        return Ok(());
    }

    // Read input file
    let bytes = fs::read(&cli.input)
        .with_context(|| format!("Failed to read input file: {}", cli.input.display()))?;

    if cli.verbose {
        eprintln!("File size: {} bytes", bytes.len());
    }

    // Check if input is a ZIP container
    let is_zip = fig2json::parser::is_zip_container(&bytes);

    // Validate arguments based on file type
    if is_zip {
        // ZIP mode: require extract_dir, forbid -o
        let extract_dir = cli.extract_dir.as_ref()
            .ok_or_else(|| anyhow!("ZIP files require an extraction directory as second argument"))?;

        if cli.output.is_some() {
            bail!("Cannot use -o/--output flag with extraction directory (ZIP mode)");
        }

        // ZIP extraction mode
        handle_zip_mode(&bytes, extract_dir, cli.compact, cli.verbose, cli.raw)?;
    } else {
        // Regular .fig file mode
        if cli.verbose {
            eprintln!("Converting to JSON...");
        }

        // Determine base directory for image file operations
        let base_dir = if let Some(output_path) = &cli.output {
            output_path.parent()
        } else {
            // If outputting to stdout, use current directory
            Some(std::path::Path::new("."))
        };

        let json = fig2json::convert(&bytes, base_dir).context("Failed to convert .fig file to JSON")?;

        if cli.verbose {
            eprintln!("Conversion successful!");
        }

        // Format output (pretty by default, compact if flag is set)
        let output = if cli.compact {
            serde_json::to_string(&json)?
        } else {
            serde_json::to_string_pretty(&json)?
        };

        // Write output
        match cli.output.as_ref() {
            Some(path) => {
                if cli.verbose {
                    eprintln!("Writing output to: {}", path.display());
                }
                fs::write(path, &output)
                    .with_context(|| format!("Failed to write output file: {}", path.display()))?;
                if cli.verbose {
                    eprintln!("Done!");
                }
            }
            None => {
                println!("{}", output);
            }
        }

        // If --raw flag is set, also generate raw JSON file
        if cli.raw {
            if cli.verbose {
                eprintln!("Converting to raw JSON...");
            }

            let raw_json = fig2json::convert_raw(&bytes).context("Failed to convert .fig file to raw JSON")?;

            let raw_output = if cli.compact {
                serde_json::to_string(&raw_json)?
            } else {
                serde_json::to_string_pretty(&raw_json)?
            };

            // Determine raw output path
            let raw_path = match cli.output.as_ref() {
                Some(path) => {
                    // Derive .raw.json from output path
                    let mut raw = path.clone();
                    raw.set_extension("raw.json");
                    raw
                }
                None => {
                    // Derive from input path
                    cli.input.with_extension("raw.json")
                }
            };

            if cli.verbose {
                eprintln!("Writing raw output to: {}", raw_path.display());
            }

            fs::write(&raw_path, raw_output)
                .with_context(|| format!("Failed to write raw output file: {}", raw_path.display()))?;

            if cli.verbose {
                eprintln!("Raw JSON done!");
            }
        }
    }

    Ok(())
}

/// Handle ZIP extraction mode: extract all files and convert all .fig files found
fn handle_zip_mode(zip_bytes: &[u8], extract_dir: &PathBuf, compact: bool, verbose: bool, raw: bool) -> Result<()> {
    if verbose {
        eprintln!("ZIP file detected - extracting to: {}", extract_dir.display());
    }

    // Extract entire ZIP to directory
    fig2json::parser::extract_zip_to_directory(zip_bytes, extract_dir)
        .context("Failed to extract ZIP file")?;

    if verbose {
        eprintln!("ZIP extracted successfully");
        eprintln!("Searching for .fig files...");
    }

    // Find all .fig files in extracted contents
    let fig_files = find_fig_files(extract_dir)?;

    if fig_files.is_empty() {
        bail!("No .fig files found in ZIP archive");
    }

    let file_count = fig_files.len();

    if verbose {
        eprintln!("Found {} .fig file(s)", file_count);
    }

    // Convert each .fig file
    for fig_path in fig_files {
        let relative_path = fig_path.strip_prefix(extract_dir)
            .unwrap_or(&fig_path);

        if verbose {
            eprintln!("Converting: {}", relative_path.display());
        }

        // Read .fig file
        let fig_bytes = fs::read(&fig_path)
            .with_context(|| format!("Failed to read .fig file: {}", fig_path.display()))?;

        // Determine base directory for image file operations (parent of .fig file)
        let base_dir = fig_path.parent();

        // Convert to JSON
        let json = fig2json::convert(&fig_bytes, base_dir)
            .with_context(|| format!("Failed to convert: {}", fig_path.display()))?;

        // Format output (pretty by default, compact if flag is set)
        let output = if compact {
            serde_json::to_string(&json)?
        } else {
            serde_json::to_string_pretty(&json)?
        };

        // Determine output path: same as .fig but with .json extension
        let output_path = fig_path.with_extension("json");

        // Write JSON file
        fs::write(&output_path, output)
            .with_context(|| format!("Failed to write output: {}", output_path.display()))?;

        if verbose {
            eprintln!("  → {}", output_path.strip_prefix(extract_dir).unwrap_or(&output_path).display());
        }

        // If --raw flag is set, also generate raw JSON file
        if raw {
            let raw_json = fig2json::convert_raw(&fig_bytes)
                .with_context(|| format!("Failed to convert to raw JSON: {}", fig_path.display()))?;

            let raw_output = if compact {
                serde_json::to_string(&raw_json)?
            } else {
                serde_json::to_string_pretty(&raw_json)?
            };

            // Determine raw output path: same as .fig but with .raw.json extension
            let raw_output_path = fig_path.with_extension("raw.json");

            // Write raw JSON file
            fs::write(&raw_output_path, raw_output)
                .with_context(|| format!("Failed to write raw output: {}", raw_output_path.display()))?;

            if verbose {
                eprintln!("  → {}", raw_output_path.strip_prefix(extract_dir).unwrap_or(&raw_output_path).display());
            }
        }
    }

    if verbose {
        eprintln!("Done! Converted {} file(s)", file_count);
    }

    Ok(())
}

/// Recursively find all .fig files in a directory
fn find_fig_files(dir: &PathBuf) -> Result<Vec<PathBuf>> {
    let mut fig_files = Vec::new();

    fn visit_dir(dir: &PathBuf, fig_files: &mut Vec<PathBuf>) -> Result<()> {
        if dir.is_dir() {
            for entry in fs::read_dir(dir)? {
                let entry = entry?;
                let path = entry.path();

                if path.is_dir() {
                    visit_dir(&path, fig_files)?;
                } else if path.extension().and_then(|s| s.to_str()) == Some("fig") {
                    fig_files.push(path);
                }
            }
        }
        Ok(())
    }

    visit_dir(dir, &mut fig_files)?;
    Ok(fig_files)
}
