//! Create3D command-line tools.

use std::path::PathBuf;
use std::time::Instant;

use c3d_core::math::Vec3;
use c3d_core::{init_logging, LoggingConfig, UlidGenerator};
use c3d_project::{
    Focus, Look, PlyExportFormat, PlyExportOptions, Project, ProjectTemplate, Recipe, View,
};
use c3d_scene_ops::{SceneOperation, Transaction, TransactionManager};
use c3d_scene_schema::TransformOp;
use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(name = "create3d-cli", about = "Create3D command-line tools")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Create a project from a built-in template.
    Create {
        /// Project output directory.
        #[arg(long)]
        output: PathBuf,
        /// Project name.
        #[arg(long, default_value = "create3d-project")]
        name: String,
        /// Template id (`list-templates` for options).
        #[arg(long, default_value = "mesh-scene")]
        template: String,
    },
    /// List built-in project templates.
    ListTemplates,
    /// Benchmark large-scene transaction replay throughput.
    Bench {
        /// Number of entities to create for the benchmark scene.
        #[arg(long, default_value_t = 1_024)]
        entities: usize,
        /// Number of translate replay iterations.
        #[arg(long, default_value_t = 256)]
        iterations: usize,
    },
    /// Build a parametric model recipe into a new or existing project.
    Build {
        /// Recipe JSON file.
        #[arg(long)]
        recipe: PathBuf,
        /// Project output directory.
        #[arg(long)]
        output: PathBuf,
        /// Project name when creating a new project.
        #[arg(long, default_value = "create3d-project")]
        name: String,
    },
    /// Import a mesh file for use in recipes as `{ "op": "mesh", "name": ... }`.
    ImportMesh {
        /// glTF/GLB, STL or Collada source file.
        #[arg(long)]
        input: PathBuf,
        /// Project output directory.
        #[arg(long)]
        output: PathBuf,
        /// Mesh name used in recipes.
        #[arg(long)]
        mesh: String,
        /// Project name when creating a new project.
        #[arg(long, default_value = "create3d-project")]
        name: String,
    },
    /// Render a project's meshes to a PNG, or an animation to a PNG or GIF, on the CPU.
    Render {
        /// Existing project directory.
        #[arg(long)]
        project: PathBuf,
        /// Output .png file path, or .gif for one loop of an animation.
        #[arg(long)]
        output: PathBuf,
        /// Comma-separated views: iso, iso_back, front, back, right, left, top, bottom,
        /// or orbit:<azimuth>:<elevation> in degrees.
        #[arg(long, value_delimiter = ',', default_value = "iso,front,right,top")]
        views: Vec<String>,
        /// Pixels per view.
        #[arg(long, default_value_t = 512)]
        size: u32,
        /// Zoom in on a sphere, `x,y,z,radius` in meters. Default: the whole scene.
        #[arg(long, value_delimiter = ',', allow_hyphen_values = true)]
        focus: Option<Vec<f32>>,
        /// Animation to show; needed for .gif unless there is only one.
        #[arg(long)]
        animation: Option<String>,
        /// Comma-separated times in seconds for a .png of an animation. Default: 8 even steps.
        #[arg(long, value_delimiter = ',')]
        times: Option<Vec<f64>>,
        /// Frames per second of a .gif.
        #[arg(long, default_value_t = 20.0)]
        fps: f64,
        /// draft (instant, outlined) or studio (soft shadows, reflections, bounced light).
        #[arg(long, default_value = "draft")]
        look: String,
        /// Light paths per pixel of the studio look.
        #[arg(long, default_value_t = 64)]
        samples: u32,
        /// Leave out the floor of the studio look.
        #[arg(long)]
        no_floor: bool,
    },
    /// Find parts that run into each other when joints move; fails if there are any.
    CheckMotion {
        /// Existing project directory.
        #[arg(long)]
        project: PathBuf,
        /// Animation to check. Default: move each joint alone through its range.
        #[arg(long)]
        animation: Option<String>,
        /// Ignore contacts up to this many meters deep. Default: 0.5% of the scene's diagonal.
        #[arg(long)]
        tolerance: Option<f64>,
    },
    /// Export mesh entities from a project to a GLB snapshot.
    ExportGltf {
        /// Existing project directory.
        #[arg(long)]
        project: PathBuf,
        /// Output GLB file path.
        #[arg(long)]
        output: PathBuf,
    },
    /// Export mesh entities from a project to a USDA snapshot.
    ExportUsd {
        /// Existing project directory.
        #[arg(long)]
        project: PathBuf,
        /// Output USDA file path.
        #[arg(long)]
        output: PathBuf,
    },
    /// Export point cloud entities from a project to a PLY snapshot.
    ExportPly {
        /// Existing project directory.
        #[arg(long)]
        project: PathBuf,
        /// Output PLY file path.
        #[arg(long)]
        output: PathBuf,
        /// Write ASCII PLY instead of the default binary little-endian format.
        #[arg(long)]
        ascii: bool,
    },
    /// Export Gaussian splat entities from a project to a 3DGS PLY snapshot.
    ExportGsplat {
        /// Existing project directory.
        #[arg(long)]
        project: PathBuf,
        /// Output 3DGS PLY file path.
        #[arg(long)]
        output: PathBuf,
    },
    /// Import a glTF/GLB file into a new or existing project.
    Import {
        /// glTF/GLB source file.
        #[arg(long)]
        input: PathBuf,
        /// Project output directory.
        #[arg(long)]
        output: PathBuf,
        /// Project name when creating a new project.
        #[arg(long, default_value = "imported-project")]
        name: String,
    },
    /// Import a PLY point cloud into a new or existing project.
    ImportPly {
        /// PLY source file.
        #[arg(long)]
        input: PathBuf,
        /// Project output directory.
        #[arg(long)]
        output: PathBuf,
        /// Project name when creating a new project.
        #[arg(long, default_value = "imported-pointcloud")]
        name: String,
    },
    /// Import a 3D Gaussian splat PLY file into a new or existing project.
    ImportGsplat {
        /// 3DGS PLY source file.
        #[arg(long)]
        input: PathBuf,
        /// Project output directory.
        #[arg(long)]
        output: PathBuf,
        /// Project name when creating a new project.
        #[arg(long, default_value = "imported-gsplat")]
        name: String,
    },
    /// Import a URDF robot into a new or existing project.
    ImportUrdf {
        /// URDF source file.
        #[arg(long)]
        input: PathBuf,
        /// Project output directory.
        #[arg(long)]
        output: PathBuf,
        /// Project name when creating a new project.
        #[arg(long, default_value = "imported-robot")]
        name: String,
    },
}

fn main() {
    init_logging(&LoggingConfig::default());
    let cli = Cli::parse();

    if let Err(err) = run(cli) {
        eprintln!("error: {err}");
        std::process::exit(1);
    }
}

fn run(cli: Cli) -> Result<(), Box<dyn std::error::Error>> {
    match cli.command {
        Command::Create {
            output,
            name,
            template,
        } => create_project(output, name, template),
        Command::ListTemplates => list_templates(),
        Command::Bench {
            entities,
            iterations,
        } => bench_scene_replay(entities, iterations),
        Command::Build {
            recipe,
            output,
            name,
        } => build_model(recipe, output, name),
        Command::ImportMesh {
            input,
            output,
            mesh,
            name,
        } => import_mesh(input, output, mesh, name),
        Command::Render {
            project,
            output,
            views,
            size,
            focus,
            animation,
            times,
            fps,
            look,
            samples,
            no_floor,
        } => render(
            &Project::open(&project)?,
            output,
            views,
            size,
            focus,
            animation,
            times,
            fps,
            match look.as_str() {
                "draft" => Look::Draft,
                "studio" => Look::Studio {
                    samples,
                    floor: !no_floor,
                },
                _ => return Err(format!("unknown look `{look}`; use draft or studio").into()),
            },
        ),
        Command::CheckMotion {
            project,
            animation,
            tolerance,
        } => {
            let project = Project::open(&project)?;
            let clip = animation.map(|name| project.animation(&name)).transpose()?;
            let report = project.check_interference(clip.as_ref(), tolerance)?;
            println!("{}", serde_json::to_string_pretty(&report)?);
            match report.collisions.len() {
                0 => Ok(()),
                count => Err(format!("{count} colliding pairs").into()),
            }
        }
        Command::ExportGltf { project, output } => export_gltf(project, output),
        Command::ExportUsd { project, output } => export_usd(project, output),
        Command::ExportPly {
            project,
            output,
            ascii,
        } => export_ply(project, output, ascii),
        Command::ExportGsplat { project, output } => export_gsplat(project, output),
        Command::Import {
            input,
            output,
            name,
        } => import_gltf(input, output, name),
        Command::ImportPly {
            input,
            output,
            name,
        } => import_ply(input, output, name),
        Command::ImportGsplat {
            input,
            output,
            name,
        } => import_gsplat(input, output, name),
        Command::ImportUrdf {
            input,
            output,
            name,
        } => import_urdf(input, output, name),
    }
}

fn create_project(
    output: PathBuf,
    name: String,
    template: String,
) -> Result<(), Box<dyn std::error::Error>> {
    let template = ProjectTemplate::parse(&template).ok_or_else(|| {
        format!("unknown template `{template}`; run `list-templates` for valid ids")
    })?;
    if output.exists() && !output.join("manifest.c3d.toml").is_file() {
        return Err(format!(
            "output path `{}` exists and is not a Create3D project",
            output.display()
        )
        .into());
    }
    if output.join("manifest.c3d.toml").is_file() {
        return Err(format!(
            "project already exists at `{}`; choose an empty directory",
            output.display()
        )
        .into());
    }
    let project = Project::create_from_template(&output, name, template)?;
    println!(
        "Created `{}` template project at {} ({} entities)",
        template.id(),
        output.display(),
        project.scene().entity_count()
    );
    Ok(())
}

fn build_model(
    recipe: PathBuf,
    output: PathBuf,
    name: String,
) -> Result<(), Box<dyn std::error::Error>> {
    let recipe = Recipe::from_value(serde_json::from_str(&std::fs::read_to_string(recipe)?)?)?;
    let mut project = if output.join("manifest.c3d.toml").is_file() {
        Project::open(&output)?
    } else {
        Project::check_first_recipe(&recipe)?;
        Project::create(&output, name)?
    };
    let report = project.build_model(&mut UlidGenerator::new(), &recipe)?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

fn import_mesh(
    input: PathBuf,
    output: PathBuf,
    mesh: String,
    name: String,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut project = if output.join("manifest.c3d.toml").is_file() {
        Project::open(&output)?
    } else {
        Project::create(&output, name)?
    };
    let report = project.import_solid(&mut UlidGenerator::new(), &mesh, &input)?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn render(
    project: &Project,
    output: PathBuf,
    views: Vec<String>,
    size: u32,
    focus: Option<Vec<f32>>,
    animation: Option<String>,
    times: Option<Vec<f64>>,
    fps: f64,
    look: Look,
) -> Result<(), Box<dyn std::error::Error>> {
    let views = views
        .iter()
        .map(|name| {
            View::parse(name).ok_or_else(|| {
                format!(
                    "unknown view `{name}`; use {}, or orbit:<azimuth>:<elevation>",
                    View::NAMES.join(", ")
                )
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let focus = match focus.as_deref() {
        None => None,
        Some(&[x, y, z, radius]) => Some(Focus {
            center: Vec3::new(x, y, z),
            radius,
        }),
        Some(_) => return Err("--focus takes x,y,z,radius".into()),
    };
    let gif = output.extension().is_some_and(|e| e == "gif");
    let clip = match animation {
        Some(name) => Some(project.animation(&name)?),
        None if gif || times.is_some() => match project.animations()?.as_slice() {
            [clip] => Some(clip.clone()),
            clips => {
                let names: Vec<_> = clips.iter().map(|clip| clip.name.as_str()).collect();
                return Err(format!("choose one --animation of: [{}]", names.join(", ")).into());
            }
        },
        None => None,
    };
    let bytes = match (clip, gif) {
        (None, _) => project.render_preview(&views, size, focus, look)?,
        (Some(clip), true) => {
            project.render_animation_gif(&clip, views[0], size, fps, focus, look)?
        }
        (Some(clip), false) => {
            let times = times
                .unwrap_or_else(|| (0..8).map(|i| clip.duration * f64::from(i) / 8.0).collect());
            // The default of four views would leave no room for time.
            let views = if views.len() * times.len() > 16 {
                &views[..1]
            } else {
                &views[..]
            };
            project.render_animation(&clip, &times, views, size, focus, look)?
        }
    };
    std::fs::write(&output, bytes)?;
    println!("Rendered {}", output.display());
    Ok(())
}

fn list_templates() -> Result<(), Box<dyn std::error::Error>> {
    for template in ProjectTemplate::all() {
        println!("{}\t{}", template.id(), template.description());
    }
    Ok(())
}

fn bench_scene_replay(
    entities: usize,
    iterations: usize,
) -> Result<(), Box<dyn std::error::Error>> {
    let temp = tempfile::tempdir()?;
    let mut project = Project::create_from_template(temp.path(), "bench", ProjectTemplate::Empty)?;
    let mut ids = UlidGenerator::new();
    let mut entity_ids = Vec::with_capacity(entities);
    for index in 0..entities {
        let entity_id = ids.next_entity_id();
        entity_ids.push(entity_id);
        c3d_scene_ops::apply_operations(
            project.scene_mut(),
            &[SceneOperation::CreateEntity {
                entity_id,
                parent: None,
                name: Some(format!("Entity{index}").into()),
                transform: Default::default(),
                mesh_ref: None,
                material_binding: None,
                point_cloud_ref: None,
                gaussian_splat_ref: None,
                robot_root: None,
                robot_link: None,
                robot_joint: None,
            }],
        )?;
    }

    let mut manager = TransactionManager::new(project.scene().clone());
    let start = Instant::now();
    for step in 0..iterations {
        let entity_id = entity_ids[step % entity_ids.len()];
        manager.apply(Transaction::new(
            ids.next_transaction_id(),
            vec![SceneOperation::TransformOp {
                entity_id,
                op: TransformOp::Translate(c3d_core::math::Vec3::new(0.01, 0.0, 0.0)),
            }],
        ))?;
    }
    let elapsed = start.elapsed();
    let ops_per_sec = iterations as f64 / elapsed.as_secs_f64();
    println!(
        "bench scene replay: {entities} entities, {iterations} translate ops in {:.2?} ({ops_per_sec:.0} ops/s)",
        elapsed
    );
    Ok(())
}

fn export_gltf(project: PathBuf, output: PathBuf) -> Result<(), Box<dyn std::error::Error>> {
    let project = Project::open(&project)?;
    let report = project.export_gltf(&output)?;
    println!(
        "Exported {} meshes ({} point cloud entities, {} points, {} nodes, {} textures) to {} ({} bytes)",
        report.mesh_count,
        report.point_cloud_count,
        report.point_count,
        report.node_count,
        report.texture_count,
        output.display(),
        report.byte_length
    );
    Ok(())
}

fn export_usd(project: PathBuf, output: PathBuf) -> Result<(), Box<dyn std::error::Error>> {
    let project = Project::open(&project)?;
    let report = project.export_usd(&output)?;
    println!(
        "Exported {} meshes ({} xforms, {} textures) to {} ({} bytes)",
        report.mesh_count,
        report.prim_count,
        report.texture_count,
        output.display(),
        report.byte_length
    );
    Ok(())
}

fn export_ply(
    project: PathBuf,
    output: PathBuf,
    ascii: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let project = Project::open(&project)?;
    let options = PlyExportOptions {
        format: if ascii {
            PlyExportFormat::Ascii
        } else {
            PlyExportFormat::BinaryLittleEndian
        },
    };
    let report = project.export_ply_with_options(&output, options)?;
    let format_label = if ascii { "ASCII" } else { "binary" };
    println!(
        "Exported {} point cloud entities ({} points, {format_label} PLY) to {} ({} bytes)",
        report.entity_count,
        report.point_count,
        output.display(),
        report.byte_length
    );
    Ok(())
}

fn export_gsplat(project: PathBuf, output: PathBuf) -> Result<(), Box<dyn std::error::Error>> {
    let project = Project::open(&project)?;
    let report = project.export_gsplat_ply(&output)?;
    println!(
        "Exported {} Gaussian splat entities ({} splats) to {} ({} bytes)",
        report.entity_count,
        report.splat_count,
        output.display(),
        report.byte_length
    );
    Ok(())
}

fn import_gltf(
    input: PathBuf,
    output: PathBuf,
    name: String,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut ids = UlidGenerator::new();
    let mut project = open_or_create_project(&output, name)?;

    let report = project.import_gltf(&input, &mut ids)?;
    project.save()?;

    println!(
        "Imported {} entities, {} meshes, {} materials, {} textures into {}",
        report.entity_count,
        report.mesh_assets.len(),
        report.material_assets.len(),
        report.texture_assets.len(),
        output.display()
    );
    Ok(())
}

fn import_ply(
    input: PathBuf,
    output: PathBuf,
    name: String,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut ids = UlidGenerator::new();
    let mut project = open_or_create_project(&output, name)?;

    let report = project.import_ply(&input, &mut ids)?;
    project.save()?;

    println!(
        "Imported point cloud with {} points in {} chunks into {} (entity {})",
        report.point_count,
        report.chunk_assets.len(),
        output.display(),
        report.entity_id
    );
    Ok(())
}

fn import_gsplat(
    input: PathBuf,
    output: PathBuf,
    name: String,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut ids = UlidGenerator::new();
    let mut project = open_or_create_project(&output, name)?;

    let report = project.import_gsplat_ply(&input, &mut ids)?;
    project.save()?;

    println!(
        "Imported gaussian splats with {} splats in {} chunks into {} (entity {})",
        report.splat_count,
        report.chunk_assets.len(),
        output.display(),
        report.entity_id
    );
    Ok(())
}

fn import_urdf(
    input: PathBuf,
    output: PathBuf,
    name: String,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut ids = UlidGenerator::new();
    let mut project = open_or_create_project(&output, name)?;

    let report = project.import_urdf(&input, &mut ids)?;
    project.save()?;

    println!(
        "Imported URDF robot `{}` with {} links into {} (root entity {})",
        report.robot_name,
        report.link_entities.len(),
        output.display(),
        report.root_entity_id
    );
    Ok(())
}

fn open_or_create_project(
    output: &PathBuf,
    name: String,
) -> Result<Project, c3d_project::ProjectError> {
    if output.join("manifest.c3d.toml").is_file() {
        Project::open(output)
    } else {
        Project::create(output, name)
    }
}
