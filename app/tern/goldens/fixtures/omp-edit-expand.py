def main():
    print("hello, tern")
    print("bye")


def greet(name):
    """Say hello."""
    message = f"hello, {name}"
    print(message)
    return message


def farewell(name):
    print(f"bye, {name}")


if __name__ == "__main__":
    main()
    greet("tern")
