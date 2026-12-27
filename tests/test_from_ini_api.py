"""INI `from_ini` and the AST-direct `YamlDocument.to_csv/to_ini/to_xml` methods.

`pyq from-ini` has called `pyrs_ini::ini_to_node` since the INI spoke landed, but the
Python binding exposed only `load_ini` (configparser-backed dict) and `to_ini`, leaving
INI as the sole dialect without the `from_X` string-to-string hub converter. Likewise,
`YamlDocument` had `to_json*` / `to_toml` writing `self.ast` directly while CSV, INI
and XML required a `to_yaml()`-then-re-parse round-trip through module-level helpers.
These tests pin both halves of the symmetry.
"""

from __future__ import annotations

import pytest

import pyrs_yaml


def test_from_ini_is_exported_and_preserves_section_and_key_order():
    assert "from_ini" in pyrs_yaml.__all__
    ini = "[zeta]\nz = 1\na = two words\n[alpha]\nm = 3\n"
    yaml_text = pyrs_yaml.from_ini(ini)
    assert pyrs_yaml.safe_loads(yaml_text)[0] == {
        "zeta": {"z": "1", "a": "two words"},
        "alpha": {"m": "3"},
    }
    assert list(pyrs_yaml.safe_loads(yaml_text)[0]) == ["zeta", "alpha"]
    assert pyrs_yaml.to_ini(yaml_text) == ini


def test_from_ini_quotes_values_so_they_never_retype():
    yaml_text = pyrs_yaml.from_ini("[s]\nflag = true\nnum = 007\nempty =\n")
    assert pyrs_yaml.safe_loads(yaml_text)[0] == {"s": {"flag": "true", "num": "007", "empty": ""}}


@pytest.mark.parametrize(
    "ini",
    ["key = value\n", "[s]\nmalformed line\n"],
    ids=["before-section", "malformed-line"],
)
def test_from_ini_refuses_malformed_input_with_parse_error(ini):
    with pytest.raises(pyrs_yaml.YamlParseError) as caught:
        pyrs_yaml.from_ini(ini)
    # The localized `ini-parse-error` catalog must interpolate %{detail}; a
    # missing key would emit the bare key name instead of the reader's reason.
    message = str(caught.value)
    assert message != "ini-parse-error"
    assert "INI key before any section" in message or "malformed INI line" in message


def test_from_ini_follows_the_readers_last_wins_dedup():
    """`ini_to_node` is byte-for-byte the pyq reader, including its NodeMap dedup:
    a repeated key keeps the last value, and a repeated section replaces the body."""
    yaml_text = pyrs_yaml.from_ini("[s]\na = 1\na = 2\n[s]\nb = 3\n")
    assert pyrs_yaml.safe_loads(yaml_text)[0] == {"s": {"b": "3"}}


def test_yaml_document_to_spokes_matches_module_helpers():
    cases = [
        ('s:\n  a: "1"\n  b: "two words"\n', "to_ini"),
        ('r:\n  +@a: "1"\n  +content: "hello"\n', "to_xml"),
        ('- a: "1"\n  b: "2"\n', "to_csv"),
    ]
    for yaml_text, method in cases:
        doc = pyrs_yaml.parse(yaml_text)
        assert getattr(doc, method)() == getattr(pyrs_yaml, method)(yaml_text)


def test_yaml_document_to_csv_honours_delimiter():
    doc = pyrs_yaml.parse('- a: "1"\n  b: "2"\n')
    assert doc.to_csv(delimiter=";") == 'a;b\n"1";"2"\n'
    with pytest.raises(ValueError, match="Unsupported CSV delimiter"):
        doc.to_csv(delimiter="::")


def test_yaml_document_to_ini_reports_stable_error_code():
    doc = pyrs_yaml.parse("- 1\n- 2\n")
    with pytest.raises(pyrs_yaml.YamlSerializeError, match="E-INI-001"):
        doc.to_ini()
