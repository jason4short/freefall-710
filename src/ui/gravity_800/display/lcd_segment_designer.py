#!/usr/bin/env python3
import difflib
import sys
import re
import json
import argparse


class display_state:
    def __init__(self):
        self.segment_state = {
            "CH0_A1": False, "CH0_A2": False, "CH0_B": False,  "CH0_C": False,  "CH0_D1": False, "CH0_D2": False, "CH0_E": False,  "CH0_F": False,
            "CH0_G1": False, "CH0_G2": False, "CH0_H": False,  "CH0_I": False,  "CH0_J": False,  "CH0_K": False,  "CH0_L": False,  "CH0_M": False,
            "CH1_A1": False, "CH1_A2": False, "CH1_B": False,  "CH1_C": False,  "CH1_D1": False, "CH1_D2": False, "CH1_E": False,  "CH1_F": False,
            "CH1_G1": False, "CH1_G2": False, "CH1_H": False,  "CH1_I": False,  "CH1_J": False,  "CH1_K": False,  "CH1_L": False,  "CH1_M": False,
            "CH2_A1": False, "CH2_A2": False, "CH2_B": False,  "CH2_C": False,  "CH2_D1": False, "CH2_D2": False, "CH2_E": False,  "CH2_F": False,
            "CH2_G1": False, "CH2_G2": False, "CH2_H": False,  "CH2_I": False,  "CH2_J": False,  "CH2_K": False,  "CH2_L": False,  "CH2_M": False,
            "CH3_A1": False, "CH3_A2": False, "CH3_B": False,  "CH3_C": False,  "CH3_D1": False, "CH3_D2": False, "CH3_E": False,  "CH3_F": False,
            "CH3_G1": False, "CH3_G2": False, "CH3_H": False,  "CH3_I": False,  "CH3_J": False,  "CH3_K": False,  "CH3_L": False,  "CH3_M": False,
            "COL": False,
            "HT1": False,    "HT2": False,    "SMK": False,    "BT": False,
            "RLD": False,    "TIME": False,   "TEMP": False,
            "MP1": False,    "MP2": False,    "MP3": False,    "MP4": False,
        }

        self.segment_bit_vec_map = {
            #           0     1     2     3     4     5     6     7     8      9
            "CH0_A1": [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x00],
            "CH0_A2": [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00],
            "CH0_B":  [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80, 0x00],
            "CH0_C":  [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00],
            "CH0_D1": [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00],
            "CH0_D2": [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00],
            "CH0_E":  [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x40, 0x00, 0x00, 0x00],
            "CH0_F":  [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x20, 0x00, 0x00, 0x00],
            "CH0_G1": [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00],
            "CH0_G2": [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x20, 0x00, 0x00],
            "CH0_H":  [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00],
            "CH0_I":  [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80, 0x00, 0x00],
            "CH0_J":  [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00],
            "CH0_K":  [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00],
            "CH0_L":  [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x40, 0x00, 0x00],
            "CH0_M":  [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00],
            "CH1_A1": [0x00, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00],
            "CH1_A2": [0x00, 0x00, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x00, 0x00],
            "CH1_B":  [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80, 0x00, 0x00, 0x00],
            "CH1_C":  [0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00],
            "CH1_D1": [0x00, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00],
            "CH1_D2": [0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x00],
            "CH1_E":  [0x00, 0x00, 0x00, 0x00, 0x40, 0x00, 0x00, 0x00, 0x00, 0x00],
            "CH1_F":  [0x00, 0x00, 0x00, 0x00, 0x20, 0x00, 0x00, 0x00, 0x00, 0x00],
            "CH1_G1": [0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00],
            "CH1_G2": [0x00, 0x00, 0x00, 0x00, 0x00, 0x20, 0x00, 0x00, 0x00, 0x00],
            "CH1_H":  [0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00],
            "CH1_I":  [0x00, 0x00, 0x00, 0x00, 0x00, 0x80, 0x00, 0x00, 0x00, 0x00],
            "CH1_J":  [0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00],
            "CH1_K":  [0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00],
            "CH1_L":  [0x00, 0x00, 0x00, 0x00, 0x00, 0x40, 0x00, 0x00, 0x00, 0x00],
            "CH1_M":  [0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00],
            "CH2_A1": [0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            "CH2_A2": [0x00, 0x00, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            "CH2_B":  [0x00, 0x00, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            "CH2_C":  [0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            "CH2_D1": [0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            "CH2_D2": [0x00, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            "CH2_E":  [0x00, 0x00, 0x00, 0x40, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            "CH2_F":  [0x00, 0x00, 0x00, 0x20, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            "CH2_G1": [0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            "CH2_G2": [0x00, 0x00, 0x20, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            "CH2_H":  [0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            "CH2_I":  [0x00, 0x00, 0x00, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            "CH2_J":  [0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            "CH2_K":  [0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            "CH2_L":  [0x00, 0x00, 0x40, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            "CH2_M":  [0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            "CH3_A1": [0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            "CH3_A2": [0x00, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            "CH3_B":  [0x00, 0x00, 0x00, 0x00, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00],
            "CH3_C":  [0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            "CH3_D1": [0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            "CH3_D2": [0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            "CH3_E":  [0x40, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            "CH3_F":  [0x20, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            "CH3_G1": [0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            "CH3_G2": [0x00, 0x20, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            "CH3_H":  [0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            "CH3_I":  [0x00, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            "CH3_J":  [0x00, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            "CH3_K":  [0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            "CH3_L":  [0x00, 0x40, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            "CH3_M":  [0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            "COL":    [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x08],
            "HT1":    [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x08, 0x00],
            "HT2":    [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x20, 0x00],
            "SMK":    [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00],
            "BT":     [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x40, 0x00],
            "RLD":    [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10],
            "TIME":   [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x20],
            "TEMP":   [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x40],
            "MP1":    [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x00],
            "MP2":    [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00],
            "MP3":    [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00],
            "MP4":    [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80],
        }

    def print_state(self):
        def s(before, seg_name, after, middle=None):
            full_name = seg_name
            str_name = seg_name
            if seg_name[0] in ["0", "1", "2", "3"]:
                full_name = f"CH{seg_name[0]}_{seg_name[1:]}"
                str_name = seg_name[1:]
            full_str = ""
            if (self.segment_state[full_name]):
                full_str += "\x1b[1;31m"
            full_str += before + (middle if middle is not None else str_name) + after + "\x1b[0m"
            return full_str

        dsp_str = f"""
  {s('', 'RLD', '')}        {s('', 'TIME', '')}        {s('', 'TEMP', '')}        {s('', 'MP1', '')}      {s('', 'MP2', '')}      {s('', 'MP3', '')}      {s('', 'MP4', '')}

{s('-','3A1','-')}   {s('-','3A2','-')}        {s('-','2A1','-')}   {s('-','2A2','-')}           {s('-','1A1','-')}   {s('-','1A2','-')}        {s('-','0A1','-')}   {s('-','0A2','-')}      {s('', 'HT1', '')}
| \\    |   /  |    | \\    |   /  |       | \\    |   /  |    | \\    |   /  |
{s('','3F','')}  {s('','3H','')}   {s('','3I','')}  {s('','3J','')}   {s('','3B','')}    {s('','2F','')}  {s('','2H','')}   {s('','2I','')}  {s('','2J','')}   {s('','2B','')}  {s('','COL','','COL')}  {s('','1F','')}  {s('','1H','')}   {s('','1I','')}  {s('','1J','')}   {s('','1B','')}    {s('','0F','')}  {s('','0H','')}   {s('','0I','')}  {s('','0J','')}   {s('','0B','')}
|   \\  | /    |    |   \\  | /    |       |   \\  | /    |    |   \\  | /    |    {s('', 'SMK', '')}
{s('-','3G1','-')}     {s('-','3G2','-')}        {s('-','2G1','-')}   {s('-','2G2','-')}           {s('-','1G1','-')}   {s('-','1G2','-')}        {s('-','0G1','-')}   {s('-','0G2','-')}
|   /  | \\    |    |   /  | \\    |       |   /  | \\    |    |   /  | \\    |
{s('','3E','')}  {s('','3K','')}   {s('','3L','')}  {s('','3M','')}   {s('','3C','')}    {s('','2E','')}  {s('','2K','')}   {s('','2L','')}  {s('','2M','')}   {s('','2C','')}  {s('','COL','','COL')}  {s('','1E','')}  {s('','1K','')}   {s('','1L','')}  {s('','1M','')}   {s('','1C','')}    {s('','0E','')}  {s('','0K','')}   {s('','0L','')}  {s('','0M','')}   {s('','0C','')}    {s('','HT2','')}
| /    |   \\  |    | /    |   \\  |       | /    |   \\  |    | /    |   \\  |
{s('-','1D1','-')}    {s('-','3D2','-')}        {s('-','2D1','-')}   {s('-','2D2','-')}           {s('-','1D1','-')}   {s('-','1D2','-')}        {s('-','0D1','-')}   {s('-','0D2','-')}      {s('', 'BT', '')}
.             .    .             .       .             .    .             .
+---- CH3 ----+    +---- CH2 ----+       +---- CH1 ----+    +---- CH0 ----+

"""
        sys.stdout.write(dsp_str)
        sys.stdout.flush()

    def get_value_list(self):
        vals = [0] * 10
        for seg, on in self.segment_state.items():
            if on:
                bit_vec = self.segment_bit_vec_map[seg]
                for i in range(10):
                    vals[i] |= bit_vec[i]
        return vals

    def get_value_str(self):
        vals = [0] * 10
        for seg, on in self.segment_state.items():
            if on:
                bit_vec = self.segment_bit_vec_map[seg]
                for i in range(10):
                    vals[i] |= bit_vec[i]
        return ' '.join(f"0x{v:02X}" for v in vals)

    def _normalize_name(self, name):
        if not name:
            return None
        n = name.strip().upper()
        n = n.replace('-', '').replace(' ', '')
        if n.startswith('CH'):
            return n
        if n[0] in '0123':
            return f"CH{n[0]}_{n[1:]}"
        return n

    def toggle_segment(self, name):
        """Toggle the named segment. Accepts shorthand like '3A2' or full 'CH3_A2'.
        Returns (True, key) on success, or (False, suggestions) on failure.
        """
        if not name:
            return False, []
        key = self._normalize_name(name)
        if key and key in self.segment_state:
            self.segment_state[key] = not self.segment_state[key]
            return True, key
        # try direct uppercase name
        up = name.strip().upper()
        if up in self.segment_state:
            self.segment_state[up] = not self.segment_state[up]
            return True, up
        # fallback: provide close matches
        suggestions = difflib.get_close_matches(up, list(self.segment_state.keys()), n=8, cutoff=0.4)
        return False, suggestions

    def toggle_segments(self, names):
        """Toggle all segments in the given list. Accepts shorthand like '3A2' or full 'CH3_A2'.
        Returns (True, key) on success, or (False, suggestions) on failure.
        """
        if not names:
            return False, [], None

        keys = []
        for name in names:
            key = self._normalize_name(name)
            if key and key in self.segment_state:
                keys.append(key)
                continue

            # try direct uppercase name
            up = name.strip().upper()
            if up in self.segment_state:
                keys.append(up)
                continue

            # Failed to find a match
            suggestions = difflib.get_close_matches(up, list(self.segment_state.keys()), n=8, cutoff=0.4)
            return False, suggestions, name

        for key in keys:
            self.segment_state[key] = not self.segment_state[key]

        return True, keys, None

    def clear(self):
        for key in self.segment_state.keys():
            self.segment_state[key] = False

    def enabled_segments(self):
        return [seg for seg, on in self.segment_state.items() if on]

if __name__ == '__main__':
    # Load saved characters
    saved_state = {}
    parser = argparse.ArgumentParser(description='LCD Segment Designer')
    parser.add_argument('file', nargs='?', type=str, help='JSON file to load/save character states')
    parser.add_argument('-g', '--generate', type=str, help='Generate character table from JSON file')
    args = parser.parse_args()
    if args.file:
        try:
            with open(args.file, 'r') as f:
                saved_state = json.load(f)
        except Exception:
            pass

    display = display_state()

    if args.generate:
        try:
            with open(args.generate, 'w') as f:
                f.write("// Generated character names\n")
                f.write("#[allow(unused, non_camel_case_types, clippy::upper_case_acronyms)]\n")
                f.write("pub enum Character {\n")
                for (idx, key) in enumerate(saved_state.keys()):
                    f.write(f"    {key} = {idx},\n")
                f.write("}\n\n")
                f.write("// Character segment table\n")
                f.write(f"pub static CHARACTER_TABLE: [[u8; 10]; {len(saved_state)}] = [\n")
                for key, segs in saved_state.items():
                    display.clear()
                    ok, res_list, failed_key = display.toggle_segments(saved_state[key]["segments"])
                    if not ok:
                        if res_list:
                            res = f"Error loading saved character '{key}'. Unknown segment '{failed_key}'. Suggestions: {', '.join(res_list)}"
                        else:
                            res = f"Error loading saved character '{key}'. Unknown segment '{failed_key}'."
                        exit(1)
                    f.write(f"    [{', '.join(f'0x{v:02X}' for v in display.get_value_list())}], // {key}\n")
                f.write("];\n\n")
                f.write("// Segment table: each segment's name, and the byte and bit of the segment vector that drives it\n")
                f.write("#[allow(unused)]\n")
                f.write(f"pub static SEGMENT_TABLE: [(&str, usize, u8); {len(display.segment_bit_vec_map)}] = [\n")
                for name, bit_vec in display.segment_bit_vec_map.items():
                    bits = [(byte, bit) for byte, value in enumerate(bit_vec) for bit in range(8) if value >> bit & 1]
                    if len(bits) != 1:
                        print(f"Segment '{name}' must drive exactly one bit")
                        exit(1)
                    f.write(f"    (\"{name}\", {bits[0][0]}, {bits[0][1]}),\n")
                f.write("];\n")
        except Exception:
            print(f"Failed to generate character table for '{args.generate}'")
        exit(0)

    # Save starint cursor position for later redraws
    sys.stdout.write('\x1b[s')
    display.print_state()
    sys.stdout.write(f"'q' to quit, 's name' to save, 'l name' to load saved character, 'c' to clear\n\nCurrent state: {display.get_value_str()}\033[1F")
    sys.stdout.flush()
    try:
        while True:
            inp = input("Enter segment name: ").strip()
            # Clear the input prompt line so it doesn't remain after redraw
            try:
                sys.stdout.write('\x1b[1A')
                sys.stdout.write('\x1b[2K')
                sys.stdout.flush()
            except Exception:
                pass
            if not inp:
                continue
            if inp.lower() in ('q', 'quit', 'exit'):
                break
            if (inp.split(" ")[0].lower() in ['c', 'clear']):
                display.clear()
                ok = True
                res = "Cleared"
                failed_key = None
            elif (inp.split(" ")[0].lower() in ['s', 'save']):
                split = inp.split(" ")
                saved_state[split[1]] = {
                    "segments":display.enabled_segments()
                }
                if args.file:
                    try:
                        with open(args.file, 'w') as f:
                            json.dump(saved_state, f, indent=4)
                        ok = True
                        res = f"Saved current state as '{split[1]}'"
                        failed_key = None
                    except Exception:
                        ok = False
                        res = f"Failed to save current state as '{split[1]}'"
                        failed_key = None
            elif (inp.split(" ")[0].lower() in ['l', 'load']):
                split = inp.split(" ")
                if split[1] in saved_state:
                    display.clear()
                    ok, res_list, failed_key = display.toggle_segments(saved_state[split[1]]["segments"])
                    if ok:
                        res = f"Loaded {split[1]} with segments: {', '.join(saved_state[split[1]]['segments'])}"
                    else:
                        if res_list:
                            res = f"Error loading saved character '{split[1]}'. Unknown segment '{failed_key}'. Suggestions: {', '.join(res_list)}"
                        else:
                            res = f"Error loading saved character '{split[1]}'. Unknown segment '{failed_key}'."
                    failed_key = None if ok else failed_key
                else:
                    res = f"No saved character named '{split[1]}'."
                    ok = False
                    failed_key = None
            else:
                ok, res_list, failed_key = display.toggle_segments(re.split(r'[,\s|]+', inp))
                if ok:
                    res = f"Toggled {' '.join(res_list)}"
                else:
                    if res_list:
                        res = f"Unknown segment '{failed_key}'. Suggestions: {', '.join(res_list)}"
                    else:
                        res = f"Unknown segment '{failed_key}'."
                failed_key = None if ok else failed_key

            sys.stdout.write('\x1b[16F') # Restore starting cursor position
            sys.stdout.flush()
            display.print_state()
            sys.stdout.write('\x1b[2K')
            print(res)
            sys.stdout.write(f"\x1b[1ECurrent state: {display.get_value_str()}\x1b[1F")
    except (KeyboardInterrupt, EOFError):
        print('\nExiting.')