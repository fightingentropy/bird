"""Compile the release's validated operation defaults into Blood."""
import json
from pathlib import Path
import re
import sys

def main(path):
    table = json.loads(Path(path).read_bytes())
    table.update({
        "UserByScreenName": ["x3RLKWW1Tl7JgU7YtGxuzw"],
        "ListsManagementPageTimeline": ["47170qwZCt5aFo9cBwFoNA"],
        "CombinedLists": ["Zgz7OGd8NeY3rBq7c6n9sg"],
        "PinnedTimelines": ["5yd9V8KwzuIUF4s1pUhLqw"],
        "useStoryTopicQuery": ["I3V_Tt32aTZdw7cBdKUJbg"],
    })
    print("namespace bird\n\nfn builtin_ids(name:str)->Vec<str> {")
    for name, values in table.items():
        if not values or not all(re.fullmatch(r"[a-zA-Z0-9_-]{1,128}", token)
                                 for token in (name, *values)):
            raise ValueError("invalid query ID profile")
        print(f"    if name=={json.dumps(name)} {{return {json.dumps(values)}}}")
    print("    []\n}")
    print("fn known_operations()->Vec<str> {" + json.dumps(sorted(table)) + "}")

if __name__ == "__main__":
    main(sys.argv[1])
