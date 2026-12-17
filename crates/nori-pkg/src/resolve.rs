use std::collections::BTreeMap;

use semver::{Version, VersionReq};

use crate::index::Index;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResolveError {
    #[error("no registry has package `{0}`")]
    UnknownPackage(String),
    #[error("no version of `{id}` satisfies {requirements}")]
    Unsatisfiable { id: String, requirements: String },
    #[error("dependency resolution did not finish within {0} steps")]
    TooManySteps(usize),
}

/// The chosen version of every package, and who asked for it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Resolution {
    pub versions: BTreeMap<String, Version>,
    /// Package id to the ids that depend on it.
    pub dependents: BTreeMap<String, Vec<String>>,
}

const MAX_STEPS: usize = 20_000;

/// Pick one version per package so that every requirement holds, newest versions first.
/// `explicit` are the packages the user asked for; `index` is every registry merged.
pub fn resolve(
    explicit: &BTreeMap<String, VersionReq>,
    index: &Index,
) -> Result<Resolution, ResolveError> {
    let mut constraints: BTreeMap<String, Vec<VersionReq>> = explicit
        .iter()
        .map(|(id, req)| (id.clone(), vec![req.clone()]))
        .collect();
    let mut steps = 0;
    let mut failure = None;
    let versions = search(
        index,
        &BTreeMap::new(),
        &mut constraints,
        &mut steps,
        &mut failure,
    )?;
    let mut dependents: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (id, version) in &versions {
        for dependency in dependencies(index, id, version).keys() {
            dependents
                .entry(dependency.clone())
                .or_default()
                .push(id.clone());
        }
    }
    Ok(Resolution {
        versions,
        dependents,
    })
}

fn search(
    index: &Index,
    assigned: &BTreeMap<String, Version>,
    constraints: &mut BTreeMap<String, Vec<VersionReq>>,
    steps: &mut usize,
    failure: &mut Option<ResolveError>,
) -> Result<BTreeMap<String, Version>, ResolveError> {
    let Some(id) = constraints
        .keys()
        .find(|id| !assigned.contains_key(*id))
        .cloned()
    else {
        return Ok(assigned.clone());
    };
    let requirements = constraints[&id].clone();
    if index.versions(&id).is_empty() {
        let error = ResolveError::UnknownPackage(id);
        // Remember it: when every choice fails, this is what the caller is told, not the package the
        // search happened to start from.
        *failure = Some(error.clone());
        return Err(error);
    }
    let candidates: Vec<Version> = index
        .versions(&id)
        .into_iter()
        .map(|(version, _)| version)
        .filter(|version| requirements.iter().all(|req| req.matches(version)))
        .rev()
        .collect();
    if candidates.is_empty() {
        let requirements = requirements
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        let error = ResolveError::Unsatisfiable { id, requirements };
        *failure = Some(error.clone());
        return Err(error);
    }
    for version in candidates {
        *steps += 1;
        if *steps > MAX_STEPS {
            return Err(ResolveError::TooManySteps(MAX_STEPS));
        }
        let mut next = assigned.clone();
        next.insert(id.clone(), version.clone());
        let added = dependencies(index, &id, &version);
        for (dependency, req) in &added {
            constraints
                .entry(dependency.clone())
                .or_default()
                .push(req.clone());
        }
        let result = search(index, &next, constraints, steps, failure);
        for dependency in added.keys() {
            if let Some(reqs) = constraints.get_mut(dependency) {
                reqs.pop();
            }
        }
        match result {
            Ok(solution) => return Ok(solution),
            Err(error @ ResolveError::TooManySteps(_)) => return Err(error),
            Err(_) => continue,
        }
    }
    Err(failure.clone().unwrap_or(ResolveError::UnknownPackage(id)))
}

fn dependencies(index: &Index, id: &str, version: &Version) -> BTreeMap<String, VersionReq> {
    index
        .versions(id)
        .into_iter()
        .find(|(candidate, _)| candidate == version)
        .map(|(_, entry)| {
            entry
                .dependencies
                .iter()
                .filter_map(|(id, req)| VersionReq::parse(req).ok().map(|req| (id.clone(), req)))
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index(raw: &str) -> Index {
        Index::parse(raw.as_bytes()).unwrap()
    }

    #[test]
    fn picks_the_newest_versions_that_satisfy_everyone() {
        let index = index(
            r#"{"packages":{
                "app":{"versions":{"1.0.0":{"archive":"a","dependencies":{"lib":"^1.0"}},"2.0.0":{"archive":"a","dependencies":{"lib":"^2.0"}}}},
                "lib":{"versions":{"1.0.0":{"archive":"l"},"1.5.0":{"archive":"l"},"2.0.0":{"archive":"l"}}}
            }}"#,
        );
        let explicit = BTreeMap::from([("app".to_owned(), VersionReq::parse("*").unwrap())]);
        let resolved = resolve(&explicit, &index).unwrap();
        assert_eq!(resolved.versions["app"], Version::new(2, 0, 0));
        assert_eq!(resolved.versions["lib"], Version::new(2, 0, 0));
        assert_eq!(resolved.dependents["lib"], ["app"]);

        let explicit = BTreeMap::from([("app".to_owned(), VersionReq::parse("^1.0").unwrap())]);
        let resolved = resolve(&explicit, &index).unwrap();
        assert_eq!(resolved.versions["lib"], Version::new(1, 5, 0));
    }

    #[test]
    fn backtracks_when_a_newer_choice_conflicts() {
        let index = index(
            r#"{"packages":{
                "app":{"versions":{"1.0.0":{"archive":"a","dependencies":{"left":"^1.0","right":"^1.0"}}}},
                "left":{"versions":{"1.0.0":{"archive":"l","dependencies":{"shared":"<2.0"}},"1.1.0":{"archive":"l","dependencies":{"shared":">=2.0"}}}},
                "right":{"versions":{"1.0.0":{"archive":"r","dependencies":{"shared":"<2.0"}}}},
                "shared":{"versions":{"1.0.0":{"archive":"s"},"2.0.0":{"archive":"s"}}}
            }}"#,
        );
        let explicit = BTreeMap::from([("app".to_owned(), VersionReq::parse("*").unwrap())]);
        let resolved = resolve(&explicit, &index).unwrap();
        assert_eq!(resolved.versions["left"], Version::new(1, 0, 0));
        assert_eq!(resolved.versions["shared"], Version::new(1, 0, 0));
    }

    #[test]
    fn reports_unknown_and_unsatisfiable_packages() {
        let index = index(r#"{"packages":{"a":{"versions":{"1.0.0":{"archive":"a"}}}}}"#);
        let explicit = BTreeMap::from([("missing".to_owned(), VersionReq::parse("*").unwrap())]);
        assert_eq!(
            resolve(&explicit, &index),
            Err(ResolveError::UnknownPackage("missing".into()))
        );
        let explicit = BTreeMap::from([("a".to_owned(), VersionReq::parse("^2.0").unwrap())]);
        assert!(matches!(
            resolve(&explicit, &index),
            Err(ResolveError::Unsatisfiable { .. })
        ));
    }
}
