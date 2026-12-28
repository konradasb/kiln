import json
import sys
import unittest
from pathlib import Path

import kiln
from kiln import _models

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import generate


class ModelTest(unittest.TestCase):
    def test_the_models_are_up_to_date(self) -> None:
        written = "Run python3 sdk/python/generate.py"
        self.assertEqual(generate.MODELS.read_text(), generate.generate(), written)

    def test_every_public_model_is_exported(self) -> None:
        # Documents that only the package itself sends and receives are excluded.
        inner = {
            "BootSpec",
            "ForkedChild",
            "Forks",
            "MergeUnlistedLayers",
            "MigrateVm",
            "NewOverlay",
            "OverlayFiles",
            "PassedFile",
            "ReclaimedMemory",
            "UseMergedLayer",
            "VmList",
        }
        document = json.loads((generate.ROOT / "docs/openapi.json").read_text())
        for name in document["components"]["schemas"]:
            is_inner = name in inner or name.startswith(
                (
                    "Add",
                    "New",
                    "Create",
                    "Record",
                    "Saved",
                    "Incremental",
                    "MemorySource",
                    "Streamed",
                )
            )
            if not is_inner:
                self.assertIs(getattr(kiln, name), getattr(_models, name))
