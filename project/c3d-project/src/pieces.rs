//! Solids of a recipe one by one, to build them in several places at once.

use std::collections::HashSet;

use c3d_solid::{Part, PartReport, Recipe};

use crate::error::{ProjectError, ProjectResult};
use crate::model::encode;
use crate::Project;

/// A solid that is ready for [`Project::build_model_from`].
#[derive(Debug, Clone, PartialEq)]
pub struct Piece {
    /// Parts of any model with this key look like it, see [`Part::key`].
    pub key: String,
    /// Its measurements.
    pub report: PartReport,
    /// The mesh as it is stored.
    pub mesh: Vec<u8>,
}

impl Piece {
    /// For sending it somewhere else.
    pub fn to_bytes(&self) -> Vec<u8> {
        let about = serde_json::to_vec(&(&self.key, &self.report)).expect("it is plain data");
        let mut bytes = (about.len() as u32).to_le_bytes().to_vec();
        bytes.extend(about);
        bytes.extend(&self.mesh);
        bytes
    }

    /// Read what [`Self::to_bytes`] wrote.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let (length, rest) = bytes.split_first_chunk()?;
        let (about, mesh) = rest.split_at_checked(u32::from_le_bytes(*length) as usize)?;
        let (key, report) = serde_json::from_slice(about).ok()?;
        let mesh = mesh.to_vec();
        Some(Self { key, report, mesh })
    }
}

/// The parts of a recipe that starts a new project.
pub struct Plan {
    recipe: Recipe,
    parts: Vec<(Part, String)>,
}

impl Plan {
    /// Find out what there is to build, and explain mistakes.
    pub fn new(recipe: &Recipe) -> ProjectResult<Self> {
        let parts = Project::first_parts(recipe)?.into_iter();
        Ok(Self {
            recipe: recipe.clone(),
            parts: parts.map(|part| (part.clone(), part.key())).collect(),
        })
    }

    /// What it is a plan of.
    pub fn recipe(&self) -> &Recipe {
        &self.recipe
    }

    /// Numbers of the parts to build, apart from those that look the same as others or that
    /// are `known` by their keys.
    pub fn missing(&self, known: impl Fn(&str) -> bool) -> Vec<usize> {
        let mut seen = HashSet::new();
        let parts = self.parts.iter().enumerate();
        parts
            .filter(|(_, (part, key))| part.shape.is_some() && !known(key) && seen.insert(key))
            .map(|(number, _)| number)
            .collect()
    }

    /// Build the solid of one part.
    pub fn build(&self, number: usize) -> ProjectResult<Piece> {
        let part = self.parts.get(number);
        let built = part.and_then(|(part, key)| Some((part, key, part.build()?)));
        let (part, key, built) =
            built.ok_or_else(|| ProjectError::Recipe(format!("no solid {number}")))?;
        let (mesh, report) = built.map_err(|err| ProjectError::Recipe(err.to_string()))?;
        Ok(Piece {
            key: key.clone(),
            report,
            mesh: encode(mesh, part.pivot.as_vec3())?,
        })
    }
}
