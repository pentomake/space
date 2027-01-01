use crate::{collection::SizeRange, string::StringParam};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PathParams {
    components: SizeRange,

    component_regex: StringParam,
}

impl PathParams {
    pub fn components(&self) -> SizeRange {
        self.components.clone()
    }

    pub fn with_components(mut self, components: impl Into<SizeRange>) -> Self {
        self.components = components.into();
        self
    }

    pub fn component_regex(&self) -> StringParam {
        self.component_regex
    }

    pub fn with_component_regex(
        mut self,
        component_regex: impl Into<StringParam>,
    ) -> Self {
        self.component_regex = component_regex.into();
        self
    }
}

impl Default for PathParams {
    fn default() -> Self {
        Self {
            components: (0..8).into(),

            component_regex: StringParam::default(),
        }
    }
}
