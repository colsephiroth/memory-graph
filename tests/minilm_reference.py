"""Makes a model with the shape of all-MiniLM-L6-v2 but random weights, and
what PyTorch gets from it for a few texts. It is right for checking the
arithmetic, the speed and the size, and knows nothing about meaning.

Needs torch and transformers. Usage: python minilm_reference.py FOLDER
"""

import json
import string
import sys

import torch
from transformers import BertConfig, BertModel, BertTokenizerFast

folder = sys.argv[1]
torch.manual_seed(1)
shape = dict(hidden_size=384, num_hidden_layers=6, num_attention_heads=12, intermediate_size=1536)
model = BertModel(BertConfig(vocab_size=30522, **shape)).eval()
model.save_pretrained(folder)

pieces = ["[PAD]", "[UNK]", "[CLS]", "[SEP]", "[MASK]"]
pieces += "the kiln vent fire heat slow door clay river cost over night at degree house".split()
letters = string.ascii_lowercase + string.digits
pieces += list(letters + string.punctuation) + ["##" + letter for letter in letters] + ["##ing", "##s"]
pieces += [f"[unused{n}]" for n in range(30522 - len(pieces))]
tokenizer = BertTokenizerFast(vocab={piece: n for n, piece in enumerate(pieces)}, do_lower_case=True)
tokenizer.save_pretrained(folder)

expected = []
for text in ["The kiln vents fire slowly", "Kilns; doors! Überheat 1,240", "x", "the kiln " * 300]:
    read = tokenizer([text], truncation=True, max_length=256, return_tensors="pt")
    with torch.no_grad():
        average = model(**read).last_hidden_state.mean(1)
    expected.append([text, torch.nn.functional.normalize(average, dim=1)[0].tolist()])
with open(f"{folder}/expected.json", "w") as file:
    json.dump(expected, file)
