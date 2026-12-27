//! Runs all-MiniLM-L6-v2, or another BERT model used the same way, on the
//! processor. Nothing is downloaded: the folder has to hold the model's own
//! `config.json`, `tokenizer.json` and `model.safetensors`.

use crate::meaning::Model;
use crate::{Error, Result};
use candle_core::{DType, Device, Tensor};
use candle_nn::VarBuilder;
use candle_transformers::models::bert::{BertModel, Config};
use std::path::Path;
use tokenizers::{Tokenizer, TruncationParams};

/// The length all-MiniLM-L6-v2 is meant for, in word pieces. The rest of a long
/// memory is left out.
const LONGEST: usize = 256;

pub struct MiniLm {
    id: u32,
    size: usize,
    bert: BertModel,
    tokenizer: Tokenizer,
}

impl MiniLm {
    pub fn load(dir: &Path) -> Result<Self> {
        let read = |name: &str| {
            let path = dir.join(name);
            std::fs::read(&path)
                .map_err(|e| Error::Invalid(format!("can't read {}: {e}", path.display())))
        };
        let config: Config = serde_json::from_slice(&read("config.json")?).map_err(broken)?;
        let mut tokenizer = Tokenizer::from_bytes(read("tokenizer.json")?).map_err(broken)?;
        let truncation = TruncationParams {
            max_length: LONGEST,
            ..Default::default()
        };
        tokenizer
            .with_truncation(Some(truncation))
            .map_err(broken)?
            .with_padding(None);
        let weights = read("model.safetensors")?;
        let id = crc32fast::hash(&weights);
        let weights = VarBuilder::from_buffered_safetensors(weights, DType::F32, &Device::Cpu);
        Ok(Self {
            id,
            size: config.hidden_size,
            bert: BertModel::load(weights.map_err(broken)?, &config).map_err(broken)?,
            tokenizer,
        })
    }
}

impl Model for MiniLm {
    fn id(&self) -> u32 {
        self.id
    }

    fn size(&self) -> usize {
        self.size
    }

    /// The average over all word pieces, scaled to length 1, which is how the
    /// model was trained to be used.
    fn vector(&self, text: &str) -> Result<Vec<f32>> {
        let pieces = self.tokenizer.encode(text, true).map_err(broken)?;
        let run = || -> candle_core::Result<Vec<f32>> {
            let ids = Tensor::new(pieces.get_ids(), &Device::Cpu)?.unsqueeze(0)?;
            let average = self.bert.forward(&ids, &ids.zeros_like()?, None)?.mean(1)?;
            let length = average.sqr()?.sum_all()?.sqrt()?;
            average.broadcast_div(&length)?.squeeze(0)?.to_vec1()
        };
        run().map_err(broken)
    }
}

fn broken(e: impl std::fmt::Display) -> Error {
    Error::Invalid(format!("the language model doesn't work: {e}"))
}
